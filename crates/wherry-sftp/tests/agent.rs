mod common;

use common::*;
use wherry_core::{AuthKind, Error};
use wherry_testkit::sshd::{SshAgent, Sshd};

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd and a Unix-socket ssh-agent, which Windows lacks")]
fn agent_auth() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let s = Sshd::start();
    let agent = s.start_agent();
    let empty = SshAgent::start(&[]);
    assert_ne!(agent.pid(), 0);
    unsafe { std::env::set_var("SSH_AUTH_SOCK", &agent.sock) };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let t = trusting(s.known_hosts_line());
        let mut site = key_site(&s, &s.client_key.private);
        site.auth = AuthKind::Agent;
        site.key_file = None;
        let mut b = match wherry_sftp::connect(&site, &t.ctx).await {
            Ok(b) => b,
            Err(e) => panic!("{e}\n{}", s.log()),
        };
        let home = b.home().await.unwrap();
        b.list(&home).await.unwrap();
        b.close().await.unwrap();
        let log: String = t.ctx.log.since(0).iter().map(|l| l.text.clone() + "\n").collect();
        assert!(log.contains("with SSH agent"), "{log}");
        unsafe { std::env::set_var("SSH_AUTH_SOCK", &empty.sock) };
        let err = wherry_sftp::connect(&site, &t.ctx).await.err().expect("empty agent");
        assert!(matches!(err, Error::Auth(_)), "{err:?}");
        unsafe { std::env::remove_var("SSH_AUTH_SOCK") };
        let err = wherry_sftp::connect(&site, &t.ctx).await.err().expect("no agent");
        assert!(matches!(err, Error::Auth(_)), "{err:?}");
    });
}

#[test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd and a Unix-socket ssh-agent, which Windows lacks")]
fn ask_without_password_tries_the_agent_first() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let s = Sshd::start();
    let agent = s.start_agent();
    unsafe { std::env::set_var("SSH_AUTH_SOCK", &agent.sock) };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let t = trusting(s.known_hosts_line());
        let mut site = key_site(&s, &s.client_key.private);
        site.auth = AuthKind::Ask;
        site.key_file = None;
        site.secret = None;
        let mut b = match wherry_sftp::connect(&site, &t.ctx).await {
            Ok(b) => b,
            Err(e) => panic!("{e}\n{}", s.log()),
        };
        b.close().await.unwrap();
        let log: String = t.ctx.log.since(0).iter().map(|l| l.text.clone() + "\n").collect();
        assert!(log.contains("with SSH agent"), "{log}");
        assert_eq!(t.prompter.secret_asked.load(std::sync::atomic::Ordering::SeqCst), 0);
        unsafe { std::env::remove_var("SSH_AUTH_SOCK") };
    });
}
