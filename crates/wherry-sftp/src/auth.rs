use std::path::Path;
use std::sync::Arc;

use russh::MethodKind;
use russh::client::{AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use wherry_core::{AuthKind, ConnectCtx, Error, Result, Site};

use crate::clock::PromptClock;
use crate::connect::ClientHandler;
use crate::errors;
use crate::keyfile;

pub struct Auth<'a> {
    pub handle: &'a mut Handle<ClientHandler>,
    pub site: &'a Site,
    pub ctx: &'a ConnectCtx,
    pub clock: &'a PromptClock,
    pub user: String,
}

fn methods(set: &[MethodKind]) -> String {
    let names: Vec<&str> = set.iter().map(<&str>::from).collect();
    if names.is_empty() { "none".to_string() } else { names.join(", ") }
}

fn failure(what: &str, remaining: &[MethodKind], partial: bool) -> Error {
    if partial {
        Error::Auth(format!("{what} was accepted, but the server asks for more ({})", methods(remaining)))
    } else {
        Error::Auth(format!("{what} was rejected; the server accepts: {}", methods(remaining)))
    }
}

pub fn local_user() -> String {
    std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default()
}

impl Auth<'_> {
    fn status(&self, text: String) {
        self.ctx.log.status(&self.ctx.source, text);
    }

    async fn ask(&self, prompt: &str) -> Option<String> {
        self.clock.pause(self.ctx.prompter.secret(&self.site.display_name(), prompt)).await
    }

    pub async fn run(mut self) -> Result<&'static str> {
        match self.site.auth {
            AuthKind::Password | AuthKind::Ask => {
                if self.site.auth == AuthKind::Ask && self.site.secret_str().is_none() && agent_configured() {
                    match self.agent().await {
                        Ok(method) => return Ok(method),
                        Err(Error::Auth(reason)) | Err(Error::Unsupported(reason)) | Err(Error::Connection(reason)) => {
                            self.status(format!("SSH agent login did not work ({reason}); asking for a password"));
                        }
                        Err(e) => return Err(e),
                    }
                }
                let password = match (self.site.auth, self.site.secret_str()) {
                    (_, Some(p)) => p.to_string(),
                    _ => {
                        let prompt = format!("Password for {}@{}", self.user, self.site.host);
                        self.ask(&prompt).await.ok_or_else(|| Error::Auth("no password given".into()))?
                    }
                };
                self.password(&password).await
            }
            AuthKind::KeyFile => self.key_file().await,
            AuthKind::Agent => self.agent().await,
            AuthKind::Anonymous => {
                self.status(format!("Authenticating as {} without credentials", self.user));
                match self.handle.authenticate_none(self.user.clone()).await.map_err(errors::ssh)? {
                    AuthResult::Success => Ok("none"),
                    AuthResult::Failure { remaining_methods, partial_success } => {
                        Err(failure("login without credentials", &remaining_methods, partial_success))
                    }
                }
            }
        }
    }

    async fn password(&mut self, password: &str) -> Result<&'static str> {
        self.status(format!("Authenticating as {} with password", self.user));
        let result =
            self.handle.authenticate_password(self.user.clone(), password.to_string()).await.map_err(errors::ssh)?;
        let (remaining, partial) = match result {
            AuthResult::Success => return Ok("password"),
            AuthResult::Failure { remaining_methods, partial_success } => (remaining_methods, partial_success),
        };
        if remaining.contains(&MethodKind::KeyboardInteractive) {
            return self.keyboard_interactive(password).await;
        }
        Err(failure("the password", &remaining, partial))
    }

    async fn keyboard_interactive(&mut self, password: &str) -> Result<&'static str> {
        self.status(format!("Authenticating as {} with keyboard-interactive", self.user));
        let mut reply = self
            .handle
            .authenticate_keyboard_interactive_start(self.user.clone(), None::<String>)
            .await
            .map_err(errors::ssh)?;
        let mut password_used = false;
        for _ in 0..10 {
            match reply {
                KeyboardInteractiveAuthResponse::Success => return Ok("keyboard-interactive"),
                KeyboardInteractiveAuthResponse::Failure { remaining_methods, partial_success } => {
                    return Err(failure("keyboard-interactive login", &remaining_methods, partial_success));
                }
                KeyboardInteractiveAuthResponse::InfoRequest { name, instructions, prompts } => {
                    for text in [name, instructions] {
                        if !text.trim().is_empty() {
                            self.status(text.trim().to_string());
                        }
                    }
                    let mut answers = Vec::with_capacity(prompts.len());
                    let mut used_this_round = false;
                    for p in prompts {
                        if !p.echo && !password_used && !used_this_round {
                            answers.push(password.to_string());
                            used_this_round = true;
                        } else {
                            let answer = self
                                .ask(p.prompt.trim())
                                .await
                                .ok_or_else(|| Error::Auth("keyboard-interactive login cancelled".into()))?;
                            answers.push(answer);
                        }
                    }
                    password_used |= used_this_round;
                    reply =
                        self.handle.authenticate_keyboard_interactive_respond(answers).await.map_err(errors::ssh)?;
                }
            }
        }
        Err(Error::Auth("keyboard-interactive login took too many rounds".into()))
    }

    async fn rsa_hash(&self, key_is_rsa: bool) -> Result<Option<Option<HashAlg>>> {
        if !key_is_rsa {
            return Ok(Some(None));
        }
        self.handle.best_supported_rsa_hash().await.map_err(errors::ssh)
    }

    async fn key_file(&mut self) -> Result<&'static str> {
        let path = self.site.key_file.clone().ok_or_else(|| Error::Auth("no key file is set for this site".into()))?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| Error::Auth(format!("cannot read key file {}: {e}", path.display())))?;
        let key = Arc::new(self.load_key(&text, &path).await?);
        self.status(format!(
            "Authenticating as {} with public key {} ({})",
            self.user,
            path.display(),
            key.algorithm().as_str()
        ));
        let hashes = match self.rsa_hash(key.algorithm().is_rsa()).await? {
            Some(h) => vec![h],
            None => vec![Some(HashAlg::Sha512), None],
        };
        let mut last = None;
        for hash in hashes {
            let with_hash = PrivateKeyWithHashAlg::new(key.clone(), hash);
            match self.handle.authenticate_publickey(self.user.clone(), with_hash).await.map_err(errors::ssh)? {
                AuthResult::Success => return Ok("public key"),
                AuthResult::Failure { remaining_methods, partial_success } => {
                    last = Some(failure("the key", &remaining_methods, partial_success));
                }
            }
        }
        Err(last.unwrap_or_else(|| Error::Auth("the key was rejected".into())))
    }

    async fn load_key(&self, text: &str, path: &Path) -> Result<PrivateKey> {
        let first = keyfile::decode(text, None);
        let err = match first {
            Ok(k) => return Ok(k),
            Err(e) => e,
        };
        if !is_encrypted(text, &err) {
            return Err(Error::Auth(format!(
                "cannot use key file {}: {err} (`ssh-keygen -p -f` rewrites a key in OpenSSH format)",
                path.display()
            )));
        }
        if let Some(pass) = self.site.secret_str() {
            if let Ok(k) = keyfile::decode(text, Some(pass)) {
                return Ok(k);
            }
            self.status(format!("The saved passphrase does not open {}", path.display()));
        }
        let prompt = format!("Passphrase for key {}", path.display());
        let pass = self.ask(&prompt).await.ok_or_else(|| Error::Auth("no passphrase given for the key file".into()))?;
        keyfile::decode(text, Some(&pass))
            .map_err(|_| Error::Auth(format!("wrong passphrase for key file {}", path.display())))
    }

    async fn agent(&mut self) -> Result<&'static str> {
        let mut agent = connect_agent().await?;
        let identities = agent
            .request_identities()
            .await
            .map_err(|e| Error::Auth(format!("the SSH agent did not list its keys: {e}")))?;
        if identities.is_empty() {
            return Err(Error::Auth("the SSH agent holds no keys".into()));
        }
        self.status(format!("Authenticating as {} with the SSH agent ({} keys)", self.user, identities.len()));
        let mut rsa_hash: Option<Option<Option<HashAlg>>> = None;
        let mut last = Error::Auth("no key from the SSH agent was accepted".into());
        for id in identities {
            let key = id.public_key().into_owned();
            let hash = if key.algorithm().is_rsa() {
                if rsa_hash.is_none() {
                    rsa_hash = Some(self.rsa_hash(true).await?);
                }
                rsa_hash.flatten().unwrap_or(Some(HashAlg::Sha512))
            } else {
                None
            };
            match self.handle.authenticate_publickey_with(self.user.clone(), key, hash, &mut agent).await {
                Ok(AuthResult::Success) => return Ok("SSH agent"),
                Ok(AuthResult::Failure { remaining_methods, partial_success }) => {
                    last = failure("every key from the SSH agent", &remaining_methods, partial_success);
                }
                Err(e) => {
                    self.status(format!("The SSH agent could not sign with key {}: {e}", id.comment()));
                }
            }
        }
        Err(last)
    }
}

fn is_encrypted(text: &str, err: &russh::keys::Error) -> bool {
    if matches!(err, russh::keys::Error::KeyIsEncrypted) {
        return true;
    }
    text.lines().any(|l| {
        let l = l.trim();
        l.starts_with("Proc-Type:") && l.contains("ENCRYPTED")
            || l == "-----BEGIN ENCRYPTED PRIVATE KEY-----"
            || l.strip_prefix("Encryption:").is_some_and(|v| v.trim() != "none")
    })
}

fn agent_configured() -> bool {
    if cfg!(unix) { std::env::var_os("SSH_AUTH_SOCK").is_some_and(|v| !v.is_empty()) } else { false }
}

type DynAgent =
    russh::keys::agent::client::AgentClient<Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin>>;

#[cfg(unix)]
async fn connect_agent() -> Result<DynAgent> {
    let Some(sock) = std::env::var_os("SSH_AUTH_SOCK").filter(|s| !s.is_empty()) else {
        return Err(Error::Auth("no SSH agent: SSH_AUTH_SOCK is not set".into()));
    };
    russh::keys::agent::client::AgentClient::connect_uds(&sock)
        .await
        .map(|a| a.dynamic())
        .map_err(|e| Error::Auth(format!("cannot reach the SSH agent at {}: {e}", sock.to_string_lossy())))
}

#[cfg(windows)]
async fn connect_agent() -> Result<DynAgent> {
    use russh::keys::agent::client::AgentClient;
    let mut pipes = Vec::new();
    if let Some(sock) = std::env::var_os("SSH_AUTH_SOCK").filter(|s| !s.is_empty()) {
        pipes.push(sock);
    }
    pipes.push(r"\\.\pipe\openssh-ssh-agent".into());
    let mut errors = Vec::new();
    for pipe in pipes {
        match AgentClient::connect_named_pipe(&pipe).await {
            Ok(a) => return Ok(a.dynamic()),
            Err(e) => errors.push(format!("{}: {e}", pipe.to_string_lossy())),
        }
    }
    match AgentClient::connect_pageant().await {
        Ok(a) => Ok(a.dynamic()),
        Err(e) => {
            errors.push(format!("Pageant: {e}"));
            Err(Error::Auth(format!("cannot reach an SSH agent ({})", errors.join("; "))))
        }
    }
}

#[cfg(not(any(unix, windows)))]
async fn connect_agent() -> Result<DynAgent> {
    Err(Error::Unsupported("SSH agent on this platform".into()))
}
