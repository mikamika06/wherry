use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::{Algorithm, PublicKeyOrCertificate};
use russh::{ChannelMsg, Preferred, SshId, cipher};
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::rawsession::Limits;
use wherry_core::{Backend, ConnectCtx, Error, HostKeyCheck, HostKeyInfo, Result, Site, TrustDecision};

use crate::auth::{self, Auth};
use crate::backend::{SftpBackend, Tuning};
use crate::clock::PromptClock;
use crate::errors;
use crate::known_hosts::{self, KnownHost, Verdict};

#[derive(Debug)]
pub enum HandlerError {
    Ssh(russh::Error),
    Wherry(Error),
}

impl From<russh::Error> for HandlerError {
    fn from(e: russh::Error) -> Self {
        HandlerError::Ssh(e)
    }
}

impl HandlerError {
    fn into_error(self) -> Error {
        match self {
            HandlerError::Ssh(e) => errors::ssh(e),
            HandlerError::Wherry(e) => e,
        }
    }
}

pub struct ClientHandler {
    host: String,
    port: u16,
    ctx: ConnectCtx,
    known: Arc<Vec<KnownHost>>,
    clock: Arc<PromptClock>,
    kex_count: usize,
}

impl ClientHandler {
    async fn verify(&mut self, key: &russh::keys::PublicKey) -> std::result::Result<bool, HandlerError> {
        let blob = key.to_bytes().map_err(|e| HandlerError::Wherry(Error::Protocol(format!("bad host key: {e}"))))?;
        let key_type = key.algorithm().as_str().to_string();
        let fp = known_hosts::fingerprint(&blob);
        let label = format!("{}:{}", self.host, self.port);
        let log = &self.ctx.log;
        let source = &self.ctx.source;
        log.status(source, format!("Host key of {label}: {key_type} {fp}"));
        let check = match known_hosts::check(&self.known, &self.host, self.port, &key_type, &blob) {
            Verdict::Trusted => {
                log.status(source, "Host key matches known_hosts");
                return Ok(true);
            }
            Verdict::Revoked => {
                log.error(source, format!("Host key {fp} of {label} is marked @revoked in known_hosts"));
                return Err(HandlerError::Wherry(Error::HostKeyRejected(format!("{label} (revoked key {fp})"))));
            }
            Verdict::Changed { old_fingerprint, old_type } => {
                log.error(
                    source,
                    format!(
                        "HOST KEY CHANGED for {label}: known {old_type} {old_fingerprint}, server sent {key_type} {fp}"
                    ),
                );
                HostKeyCheck::Changed { old_fingerprint }
            }
            Verdict::Unknown => HostKeyCheck::New,
        };
        if self.ctx.trust.is_host_key_session_trusted(&self.host, self.port, &fp) {
            log.status(source, "Host key was accepted earlier in this session");
            return Ok(true);
        }
        let info = HostKeyInfo {
            host: self.host.clone(),
            port: self.port,
            key_type: key_type.clone(),
            fingerprint_sha256: fp.clone(),
            check,
        };
        let decision = self.clock.pause(self.ctx.prompter.host_key(info)).await;
        match decision {
            TrustDecision::Reject => {
                log.error(source, format!("Host key {fp} of {label} rejected"));
                Err(HandlerError::Wherry(Error::HostKeyRejected(label)))
            }
            TrustDecision::AcceptOnce => {
                self.ctx.trust.trust_host_key_session(&self.host, self.port, &fp);
                log.status(source, "Host key accepted for this session");
                Ok(true)
            }
            TrustDecision::AcceptAlways => {
                self.ctx.trust.trust_host_key_session(&self.host, self.port, &fp);
                match &self.ctx.known_hosts_write {
                    Some(path) => {
                        let entry = known_hosts::line(&self.host, self.port, &key_type, &blob);
                        match known_hosts::append(path, &entry) {
                            Ok(()) => log.status(source, format!("Host key saved to {}", path.display())),
                            Err(e) => log.error(source, format!("Could not save host key to {}: {e}", path.display())),
                        }
                    }
                    None => log.status(source, "Host key accepted; no known_hosts file to save it to"),
                }
                Ok(true)
            }
        }
    }
}

impl client::Handler for ClientHandler {
    type Error = HandlerError;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let key = server_public_key.public_key();
        self.verify(&key).await
    }

    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        self.kex_count += 1;
        let cipher = names.client_cipher.as_ref();
        let aead = cipher.contains("-gcm") || cipher.contains("poly1305");
        let mac = if aead { String::new() } else { format!(", MAC {}", names.client_mac.as_ref()) };
        self.ctx.log.status(
            &self.ctx.source,
            format!(
                "{} {}, host key {}, cipher {}{}",
                if self.kex_count == 1 { "Key exchange" } else { "Key re-exchange" },
                names.kex.as_ref(),
                names.key.as_str(),
                cipher,
                mac
            ),
        );
        Ok(())
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        for line in banner.lines().filter(|l| !l.trim().is_empty()) {
            self.ctx.log.response(&self.ctx.source, line.trim_end().to_string());
        }
        Ok(())
    }
}

fn preferred(known_types: &[String]) -> Preferred {
    let defaults: Vec<Algorithm> = Preferred::DEFAULT.key.to_vec();
    let is_known = |a: &Algorithm| {
        known_types
            .iter()
            .any(|t| if matches!(a, Algorithm::Rsa { .. }) { t == "ssh-rsa" } else { a.as_str() == t.as_str() })
    };
    let (mut keys, rest): (Vec<Algorithm>, Vec<Algorithm>) = defaults.into_iter().partition(|a| is_known(a));
    keys.extend(rest);
    Preferred {
        key: Cow::Owned(keys),
        cipher: Cow::Owned(vec![
            cipher::AES_128_GCM,
            cipher::AES_256_GCM,
            cipher::CHACHA20_POLY1305,
            cipher::AES_128_CTR,
            cipher::AES_192_CTR,
            cipher::AES_256_CTR,
        ]),
        ..Preferred::DEFAULT
    }
}

pub const WINDOW: u32 = 16 << 20;
pub const MAX_PACKET: u32 = 65535;

fn config(known_types: &[String]) -> client::Config {
    client::Config {
        client_id: SshId::Standard(Cow::Borrowed(concat!("SSH-2.0-Wherry_", env!("CARGO_PKG_VERSION")))),
        preferred: preferred(known_types),
        window_size: WINDOW,
        maximum_packet_size: MAX_PACKET,
        channel_buffer_size: 1024,
        keepalive_interval: Some(Duration::from_secs(20)),
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    }
}

pub async fn connect(site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>> {
    let host = site.host.trim().trim_start_matches('[').trim_end_matches(']').to_string();
    if host.is_empty() {
        return Err(Error::Other("no host given".into()));
    }
    let port = site.effective_port();
    let clock = Arc::new(PromptClock::default());
    let limit = if ctx.timeout.is_zero() { Duration::from_secs(20) } else { ctx.timeout };
    match clock.clone().deadline(limit, establish(site, ctx, host.clone(), port, clock)).await {
        Some(r) => r,
        None => {
            let e = Error::Timeout(format!("connecting to {host}:{port} took longer than {} s", limit.as_secs()));
            ctx.log.error(&ctx.source, e.to_string());
            Err(e)
        }
    }
}

async fn establish(
    site: &Site,
    ctx: &ConnectCtx,
    host: String,
    port: u16,
    clock: Arc<PromptClock>,
) -> Result<Box<dyn Backend>> {
    let result = establish_inner(site, ctx, host, port, clock).await;
    if let Err(e) = &result {
        ctx.log.error(&ctx.source, e.to_string());
    }
    result
}

async fn establish_inner(
    site: &Site,
    ctx: &ConnectCtx,
    host: String,
    port: u16,
    clock: Arc<PromptClock>,
) -> Result<Box<dyn Backend>> {
    ctx.log.status(&ctx.source, format!("Connecting to {host}:{port}"));
    let known = Arc::new(known_hosts::load(&ctx.known_hosts_read));
    let types = known_hosts::known_types(&known, &host, port);
    let socket = tokio::net::TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|e| Error::Connection(format!("could not connect to {host}:{port}: {e}")))?;
    let _ = socket.set_nodelay(true);
    ctx.log.status(&ctx.source, format!("TCP connection to {host}:{port} established"));
    let handler =
        ClientHandler { host: host.clone(), port, ctx: ctx.clone(), known, clock: clock.clone(), kex_count: 0 };
    let mut handle =
        client::connect_stream(Arc::new(config(&types)), socket, handler).await.map_err(HandlerError::into_error)?;
    let user = if site.user.is_empty() { auth::local_user() } else { site.user.clone() };
    let method = Auth { handle: &mut handle, site, ctx, clock: &clock, user: user.clone() }.run().await?;
    ctx.log.status(&ctx.source, format!("Authenticated as {user} with {method}"));
    open_sftp(handle, ctx, format!("{host}:{port}")).await
}

async fn open_sftp(handle: Handle<ClientHandler>, ctx: &ConnectCtx, label: String) -> Result<Box<dyn Backend>> {
    let mut channel = handle.channel_open_session().await.map_err(errors::ssh)?;
    channel.request_subsystem(true, "sftp").await.map_err(errors::ssh)?;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => break,
            Some(ChannelMsg::Failure) => {
                return Err(Error::Unsupported("the server refused the sftp subsystem".into()));
            }
            Some(ChannelMsg::Close) | Some(ChannelMsg::Eof) | None => {
                return Err(Error::Connection("the server closed the channel before SFTP started".into()));
            }
            Some(_) => {}
        }
    }
    let request_timeout = (ctx.timeout.as_secs() * 3).max(60);
    let cfg = russh_sftp::client::Config {
        max_packet_len: 4 << 20,
        request_timeout_secs: request_timeout,
        ..Default::default()
    };
    let mut sftp = RawSftpSession::new_with_config(channel.into_stream(), cfg);
    let version = sftp.init().await.map_err(|e| errors::sftp(e, "SFTP init"))?;
    let mut ext: Vec<String> = version
        .extensions
        .iter()
        .map(|(k, v)| if v.chars().any(char::is_control) { format!("{k}=(binary)") } else { format!("{k}={v}") })
        .collect();
    ext.sort();
    ctx.log.status(
        &ctx.source,
        format!(
            "SFTP protocol version {}{}",
            version.version,
            if ext.is_empty() { String::new() } else { format!(", extensions: {}", ext.join(" ")) }
        ),
    );
    let has = |name: &str, ver: &str| version.extensions.get(name).is_some_and(|v| v == ver);
    let mut limits = None;
    if has("limits@openssh.com", "1")
        && let Ok(l) = sftp.limits().await
    {
        let l = Limits::from(l);
        sftp.set_limits(l);
        limits = Some(l);
    }
    let tuning = Tuning::new(limits);
    ctx.log.status(
        &ctx.source,
        format!(
            "Transfers use {} KiB reads x {} and {} KiB writes x {} in flight",
            tuning.read_chunk / 1024,
            tuning.read_depth,
            tuning.write_chunk / 1024,
            tuning.write_depth
        ),
    );
    let check_file =
        version.extensions.contains_key("check-file") || version.extensions.contains_key("check-file-name");
    Ok(Box::new(SftpBackend::new(
        handle,
        sftp,
        ctx.log.clone(),
        ctx.source.clone(),
        label,
        tuning,
        has("posix-rename@openssh.com", "1"),
        check_file,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_key_types_are_preferred() {
        let p = preferred(&["ssh-rsa".to_string()]);
        assert!(matches!(p.key[0], Algorithm::Rsa { .. }));
        let p = preferred(&["ecdsa-sha2-nistp384".to_string()]);
        assert_eq!(p.key[0].as_str(), "ecdsa-sha2-nistp384");
        assert_eq!(p.key[1].as_str(), "ssh-ed25519");
        let p = preferred(&[]);
        assert_eq!(p.key[0].as_str(), "ssh-ed25519");
        assert_eq!(p.key.len(), Preferred::DEFAULT.key.len());
    }
}
