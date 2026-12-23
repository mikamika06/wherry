mod common;

use common::*;
use wherry_core::{AuthKind, AutoPrompter, Error, Secret};
use wherry_testkit::asyncssh::{AsyncSshServer, PasswordMode};
use wherry_testkit::sshd::{KEY_PASSPHRASE, Sshd};

fn log_text(ctx: &wherry_core::ConnectCtx) -> String {
    ctx.log.since(0).iter().map(|l| format!("{}: {}\n", l.level.label(), l.text)).collect()
}

async fn key_login(s: &Sshd, key: &std::path::Path) -> String {
    let t = trusting(s.known_hosts_line());
    let site = key_site(s, key);
    let mut b = match wherry_sftp::connect(&site, &t.ctx).await {
        Ok(b) => b,
        Err(e) => panic!("connect failed: {e}\nlog:\n{}\nsshd:\n{}", log_text(&t.ctx), s.log()),
    };
    let home = b.home().await.unwrap();
    assert!(home.starts_with('/'), "{home}");
    b.close().await.unwrap();
    log_text(&t.ctx)
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn key_auth_openssh_ed25519() {
    let s = Sshd::start();
    let log = key_login(&s, &s.client_key.private).await;
    assert!(log.contains(&format!("Authenticated as {} with public key", s.user)), "{log}");
    assert!(log.contains("Connecting to 127.0.0.1"), "{log}");
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn key_auth_pem_rsa() {
    let s = Sshd::start();
    let text = std::fs::read_to_string(&s.client_key_rsa_pem.private).unwrap();
    assert!(text.starts_with("-----BEGIN RSA PRIVATE KEY-----"));
    let log = key_login(&s, &s.client_key_rsa_pem.private).await;
    assert!(log.contains("with public key"), "{log}");
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn key_auth_ecdsa_pkcs8() {
    let s = Sshd::start();
    let text = std::fs::read_to_string(&s.client_key_ecdsa_pkcs8.private).unwrap();
    assert!(text.starts_with("-----BEGIN PRIVATE KEY-----"));
    key_login(&s, &s.client_key_ecdsa_pkcs8.private).await;
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn encrypted_key_passphrase_from_site() {
    let s = Sshd::start();
    let t = trusting(s.known_hosts_line());
    let mut site = key_site(&s, &s.client_key_encrypted.private);
    site.secret = Some(Secret::new(KEY_PASSPHRASE));
    let mut b = wherry_sftp::connect(&site, &t.ctx).await.unwrap();
    b.home().await.unwrap();
    assert_eq!(t.prompter.secret_asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    let log = log_text(&t.ctx);
    assert!(!log.contains(KEY_PASSPHRASE), "{log}");
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn encrypted_key_passphrase_from_prompter() {
    let s = Sshd::start();
    let t = ctx_with(AutoPrompter::reject_all().with_secret(KEY_PASSPHRASE), &[s.known_hosts_line()]);
    let site = key_site(&s, &s.client_key_encrypted.private);
    let mut b = wherry_sftp::connect(&site, &t.ctx).await.unwrap();
    b.home().await.unwrap();
    assert_eq!(t.prompter.secret_asked.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn encrypted_key_wrong_passphrase_is_auth_error() {
    let s = Sshd::start();
    let t = ctx_with(AutoPrompter::reject_all().with_secret("not it"), &[s.known_hosts_line()]);
    let mut site = key_site(&s, &s.client_key_encrypted.private);
    site.secret = Some(Secret::new("also wrong"));
    let err = wherry_sftp::connect(&site, &t.ctx).await.err().expect("must fail");
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
    let t = trusting(s.known_hosts_line());
    let err = wherry_sftp::connect(&key_site(&s, &s.client_key_encrypted.private), &t.ctx).await.err().unwrap();
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn unauthorized_key_is_auth_error() {
    let s = Sshd::start();
    let t = trusting(s.known_hosts_line());
    let err = wherry_sftp::connect(&key_site(&s, &s.unauthorized_key.private), &t.ctx).await.err().unwrap();
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
    let mut site = key_site(&s, &s.client_key.private);
    site.key_file = Some(t.dir.path().join("missing_key"));
    let err = wherry_sftp::connect(&site, &t.ctx).await.err().unwrap();
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
}

#[tokio::test]
async fn password_auth() {
    let s = AsyncSshServer::start(PasswordMode::Password);
    let t = trusting(s.known_hosts_line());
    let site = password_site(&s, AuthKind::Password, Some(&s.password));
    let mut b = match wherry_sftp::connect(&site, &t.ctx).await {
        Ok(b) => b,
        Err(e) => panic!("{e}\n{}\n{}", log_text(&t.ctx), s.log()),
    };
    assert_eq!(b.home().await.unwrap(), "/");
    b.close().await.unwrap();
    let log = log_text(&t.ctx);
    assert!(log.contains("with password"), "{log}");
    assert!(!log.contains(&s.password), "{log}");
}

#[tokio::test]
async fn keyboard_interactive_answers_with_password() {
    let s = AsyncSshServer::start(PasswordMode::KeyboardInteractive);
    let t = trusting(s.known_hosts_line());
    let site = password_site(&s, AuthKind::Password, Some(&s.password));
    let mut b = match wherry_sftp::connect(&site, &t.ctx).await {
        Ok(b) => b,
        Err(e) => panic!("{e}\n{}\n{}", log_text(&t.ctx), s.log()),
    };
    b.home().await.unwrap();
    let log = log_text(&t.ctx);
    assert!(log.contains("with keyboard-interactive"), "{log}");
    assert!(!log.contains(&s.password), "{log}");
}

#[tokio::test]
async fn ask_prompts_for_the_password() {
    let s = AsyncSshServer::start(PasswordMode::Both);
    let t = ctx_with(AutoPrompter::reject_all().with_secret(s.password.clone()), &[s.known_hosts_line()]);
    let site = password_site(&s, AuthKind::Ask, None);
    let mut b = wherry_sftp::connect(&site, &t.ctx).await.unwrap();
    b.home().await.unwrap();
    assert_eq!(t.prompter.secret_asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    let t = trusting(s.known_hosts_line());
    let err = wherry_sftp::connect(&site, &t.ctx).await.err().unwrap();
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
}

#[tokio::test]
async fn wrong_password_is_auth_error() {
    let s = AsyncSshServer::start(PasswordMode::Both);
    let t = trusting(s.known_hosts_line());
    let site = password_site(&s, AuthKind::Password, Some("wrong password"));
    let err = wherry_sftp::connect(&site, &t.ctx).await.err().expect("must fail");
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
    assert!(!err.is_retryable());
    let s = AsyncSshServer::start(PasswordMode::KeyboardInteractive);
    let t = trusting(s.known_hosts_line());
    let site = password_site(&s, AuthKind::Password, Some("wrong password"));
    let err = wherry_sftp::connect(&site, &t.ctx).await.err().expect("must fail");
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn password_on_key_only_server_is_auth_error() {
    let s = Sshd::start();
    let t = trusting(s.known_hosts_line());
    let mut site = key_site(&s, &s.client_key.private);
    site.auth = AuthKind::Password;
    site.secret = Some(Secret::new("whatever"));
    let err = wherry_sftp::connect(&site, &t.ctx).await.err().expect("must fail");
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
}

#[tokio::test]
async fn connection_refused_and_timeout() {
    let port = wherry_testkit::env::free_port();
    let t = ctx_with(AutoPrompter::reject_all(), &[]);
    let site = wherry_core::Site {
        host: "127.0.0.1".into(),
        port,
        user: "x".into(),
        secret: Some(Secret::new("x")),
        ..Default::default()
    };
    let err = wherry_sftp::connect(&site, &t.ctx).await.err().unwrap();
    assert!(matches!(err, Error::Connection(_)), "{err:?}");
    assert!(err.is_retryable());
    let errors = t.ctx.log.since(0).into_iter().filter(|l| l.level == wherry_core::LogLevel::Error).count();
    assert_eq!(errors, 0, "the caller logs the failure once; the connector must not log it too");
    let plain = err.plain();
    assert!(
        plain.starts_with(&format!("could not connect to 127.0.0.1:{port}: the server refused the connection")),
        "{plain}"
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut t = ctx_with(AutoPrompter::reject_all(), &[]);
    t.ctx.timeout = std::time::Duration::from_millis(500);
    let site = wherry_core::Site { port: listener.local_addr().unwrap().port(), ..site };
    let start = std::time::Instant::now();
    let err = wherry_sftp::connect(&site, &t.ctx).await.err().unwrap();
    assert!(matches!(err, Error::Timeout(_)), "{err:?}");
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}
