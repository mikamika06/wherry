use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::log::Log;
use crate::prompt::{AutoPrompter, Prompter};
use crate::trust::TrustStore;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Protocol {
    #[default]
    Sftp,
    Ftp,
    Ftpes,
    Ftps,
    S3,
    WebDav,
    WebDavs,
}

impl Protocol {
    pub const ALL: [Protocol; 7] = [
        Protocol::Sftp,
        Protocol::Ftp,
        Protocol::Ftpes,
        Protocol::Ftps,
        Protocol::S3,
        Protocol::WebDav,
        Protocol::WebDavs,
    ];

    pub fn default_port(&self) -> u16 {
        match self {
            Protocol::Sftp => 22,
            Protocol::Ftp | Protocol::Ftpes => 21,
            Protocol::Ftps => 990,
            Protocol::S3 | Protocol::WebDavs => 443,
            Protocol::WebDav => 80,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Protocol::Sftp => "SFTP",
            Protocol::Ftp => "FTP",
            Protocol::Ftpes => "FTPS (explicit)",
            Protocol::Ftps => "FTPS (implicit)",
            Protocol::S3 => "S3",
            Protocol::WebDav => "WebDAV",
            Protocol::WebDavs => "WebDAV (HTTPS)",
        }
    }

    pub fn scheme(&self) -> &'static str {
        match self {
            Protocol::Sftp => "sftp",
            Protocol::Ftp => "ftp",
            Protocol::Ftpes => "ftpes",
            Protocol::Ftps => "ftps",
            Protocol::S3 => "s3",
            Protocol::WebDav => "dav",
            Protocol::WebDavs => "davs",
        }
    }

    pub fn is_ftp(&self) -> bool {
        matches!(self, Protocol::Ftp | Protocol::Ftpes | Protocol::Ftps)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthKind {
    #[default]
    Password,
    Ask,
    KeyFile,
    Agent,
    Anonymous,
}

impl AuthKind {
    pub fn label(&self) -> &'static str {
        match self {
            AuthKind::Password => "Normal (password)",
            AuthKind::Ask => "Ask for password",
            AuthKind::KeyFile => "Key file",
            AuthKind::Agent => "SSH agent",
            AuthKind::Anonymous => "Anonymous",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FtpMode {
    #[default]
    Passive,
    Active,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum S3UrlStyle {
    #[default]
    Auto,
    Path,
    VirtualHost,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Secret(s.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Site {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: AuthKind,
    pub key_file: Option<PathBuf>,
    #[serde(skip)]
    pub secret: Option<Secret>,
    pub remote_dir: String,
    pub local_dir: String,
    pub ftp_mode: FtpMode,
    pub s3_region: String,
    pub s3_url_style: S3UrlStyle,
    pub insecure_http: bool,
    pub comments: String,
}

impl Site {
    pub fn effective_port(&self) -> u16 {
        if self.port != 0 {
            return self.port;
        }
        if self.protocol == Protocol::S3 && self.insecure_http {
            return 80;
        }
        self.protocol.default_port()
    }

    pub fn display_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
        format!("{}://{}{}:{}", self.protocol.scheme(), user, self.host, self.effective_port())
    }

    pub fn secret_str(&self) -> Option<&str> {
        self.secret.as_ref().map(Secret::expose)
    }

    pub fn from_url(input: &str) -> Result<Site> {
        let input = input.trim();
        let (scheme, rest) = match input.find("://") {
            Some(i) => (input[..i].to_ascii_lowercase(), &input[i + 3..]),
            None => ("sftp".to_string(), input),
        };
        let mut site = Site::default();
        match scheme.as_str() {
            "sftp" | "ssh" => site.protocol = Protocol::Sftp,
            "ftp" => site.protocol = Protocol::Ftp,
            "ftpes" => site.protocol = Protocol::Ftpes,
            "ftps" => site.protocol = Protocol::Ftps,
            "s3" | "s3+https" => site.protocol = Protocol::S3,
            "s3+http" => {
                site.protocol = Protocol::S3;
                site.insecure_http = true;
            }
            "dav" | "webdav" | "http" => site.protocol = Protocol::WebDav,
            "davs" | "webdavs" | "https" => site.protocol = Protocol::WebDavs,
            other => return Err(Error::Other(format!("unknown scheme {other}"))),
        }
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let (userinfo, hostport) = match authority.rfind('@') {
            Some(i) => (Some(&authority[..i]), &authority[i + 1..]),
            None => (None, authority),
        };
        if let Some(ui) = userinfo {
            match ui.find(':') {
                Some(i) => {
                    site.user = percent_decode(&ui[..i]);
                    site.secret = Some(Secret::new(percent_decode(&ui[i + 1..])));
                }
                None => site.user = percent_decode(ui),
            }
        }
        let (host, port) = split_host_port(hostport)?;
        if host.is_empty() {
            return Err(Error::Other("missing host".into()));
        }
        site.host = host;
        site.port = port.unwrap_or(0);
        if !path.is_empty() && path != "/" {
            site.remote_dir = percent_decode(path);
        }
        if site.protocol == Protocol::S3 && site.s3_region.is_empty() {
            site.s3_region = "us-east-1".to_string();
        }
        if site.user.is_empty() && site.protocol.is_ftp() {
            site.auth = AuthKind::Anonymous;
        }
        Ok(site)
    }
}

fn split_host_port(s: &str) -> Result<(String, Option<u16>)> {
    if let Some(rest) = s.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| Error::Other("bad IPv6 address".into()))?;
        let host = rest[..end].to_string();
        let after = &rest[end + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p.parse().map_err(|_| Error::Other(format!("bad port {p}")))?),
            None => None,
        };
        return Ok((host, port));
    }
    match s.rfind(':') {
        Some(i) if s[..i].find(':').is_none() => {
            let p = &s[i + 1..];
            let port =
                if p.is_empty() { None } else { Some(p.parse().map_err(|_| Error::Other(format!("bad port {p}")))?) };
            Ok((s[..i].to_string(), port))
        }
        _ => Ok((s.to_string(), None)),
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(v) = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Clone)]
pub struct ConnectCtx {
    pub prompter: Arc<dyn Prompter>,
    pub trust: Arc<TrustStore>,
    pub known_hosts_read: Vec<PathBuf>,
    pub known_hosts_write: Option<PathBuf>,
    pub log: Log,
    pub source: String,
    pub timeout: Duration,
}

impl std::fmt::Debug for ConnectCtx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectCtx")
            .field("known_hosts_read", &self.known_hosts_read)
            .field("known_hosts_write", &self.known_hosts_write)
            .field("source", &self.source)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl ConnectCtx {
    pub fn new(prompter: Arc<dyn Prompter>, trust: Arc<TrustStore>, log: Log) -> Self {
        ConnectCtx {
            prompter,
            trust,
            known_hosts_read: Vec::new(),
            known_hosts_write: None,
            log,
            source: "browse".to_string(),
            timeout: Duration::from_secs(20),
        }
    }

    pub fn for_tests(prompter: Arc<dyn Prompter>, known_hosts: Option<PathBuf>) -> Self {
        let mut ctx = ConnectCtx::new(prompter, Arc::new(TrustStore::in_memory()), Log::new(10_000));
        if let Some(p) = known_hosts {
            ctx.known_hosts_read = vec![p.clone()];
            ctx.known_hosts_write = Some(p);
        }
        ctx
    }

    pub fn auto_accept() -> Self {
        Self::for_tests(Arc::new(AutoPrompter::accept_all()), None)
    }

    pub fn with_source(&self, source: impl Into<String>) -> Self {
        let mut c = self.clone();
        c.source = source.into();
        c
    }

    pub fn app_paths() -> Option<AppPaths> {
        let dirs = directories::ProjectDirs::from("", "", "Wherry")?;
        let config = dirs.config_dir().to_path_buf();
        let home_known = directories::BaseDirs::new().map(|b| b.home_dir().join(".ssh").join("known_hosts"));
        Some(AppPaths {
            sites: config.join("sites.json"),
            known_hosts: config.join("known_hosts"),
            user_known_hosts: home_known,
            trusted_certs: config.join("trusted_certs.json"),
            transfer_log: config.join("transfers.log"),
            settings: config.join("settings.json"),
            config,
        })
    }
}

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub config: PathBuf,
    pub sites: PathBuf,
    pub known_hosts: PathBuf,
    pub user_known_hosts: Option<PathBuf>,
    pub trusted_certs: PathBuf,
    pub transfer_log: PathBuf,
    pub settings: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_urls() {
        let s = Site::from_url("sftp://bob:p%40ss@example.com:2222/home/bob").unwrap();
        assert_eq!(s.protocol, Protocol::Sftp);
        assert_eq!(s.user, "bob");
        assert_eq!(s.secret_str(), Some("p@ss"));
        assert_eq!(s.host, "example.com");
        assert_eq!(s.effective_port(), 2222);
        assert_eq!(s.remote_dir, "/home/bob");
        let s = Site::from_url("s3+http://AKIA:secret@127.0.0.1:9000/bucket").unwrap();
        assert_eq!(s.protocol, Protocol::S3);
        assert!(s.insecure_http);
        assert_eq!(s.s3_region, "us-east-1");
        let s = Site::from_url("ftps://[::1]").unwrap();
        assert_eq!(s.host, "::1");
        assert_eq!(s.effective_port(), 990);
        assert_eq!(s.auth, AuthKind::Anonymous);
        let s = Site::from_url("host.example").unwrap();
        assert_eq!(s.protocol, Protocol::Sftp);
        assert!(format!("{:?}", Site::from_url("ftp://a:b@c").unwrap()).contains("***"));
    }
}
