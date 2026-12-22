mod common;

use std::process::Command;

use common::*;
use wherry_core::{AutoPrompter, Error, HostKeyCheck, TrustDecision};
use wherry_testkit::sshd::Sshd;

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn new_key_accept_once_then_no_prompt_in_session() {
    let s = Sshd::start();
    let t = ctx_with(decision_prompter(TrustDecision::AcceptOnce), &[]);
    let site = key_site(&s, &s.client_key.private);
    let mut b = wherry_sftp::connect(&site, &t.ctx).await.unwrap();
    b.home().await.unwrap();
    assert_eq!(t.prompter.host_key_count(), 1);
    let info = t.prompter.last_host_key.lock().unwrap().clone().unwrap();
    assert_eq!(info.check, HostKeyCheck::New);
    assert_eq!(info.fingerprint_sha256, s.host_key.fingerprint);
    assert_eq!(info.key_type, "ssh-ed25519");
    assert_eq!((info.host.as_str(), info.port), ("127.0.0.1", s.port));
    let mut again = wherry_sftp::connect(&site, &t.ctx.with_source("transfer 1")).await.unwrap();
    again.home().await.unwrap();
    assert_eq!(t.prompter.host_key_count(), 1);
    assert_eq!(std::fs::read_to_string(&t.known_hosts).unwrap(), "");
    let other = fresh_trust(&t.ctx);
    wherry_sftp::connect(&site, &other).await.unwrap();
    assert_eq!(t.prompter.host_key_count(), 2);
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn accept_always_writes_known_hosts() {
    let s = Sshd::start();
    let t = ctx_with(decision_prompter(TrustDecision::AcceptAlways), &[]);
    let site = key_site(&s, &s.client_key.private);
    wherry_sftp::connect(&site, &t.ctx).await.unwrap();
    assert_eq!(t.prompter.host_key_count(), 1);
    let text = std::fs::read_to_string(&t.known_hosts).unwrap();
    assert_eq!(text, format!("{}\n", s.known_hosts_line()));
    let strict = ctx_with(AutoPrompter::reject_all(), &[]);
    let mut ctx = fresh_trust(&strict.ctx);
    ctx.known_hosts_read = vec![t.known_hosts.clone()];
    let mut b = wherry_sftp::connect(&site, &ctx).await.unwrap();
    b.home().await.unwrap();
    assert_eq!(strict.prompter.host_key_count(), 0);
    let ssh_keygen = Command::new("ssh-keygen")
        .arg("-F")
        .arg(format!("[127.0.0.1]:{}", s.port))
        .arg("-f")
        .arg(&t.known_hosts)
        .output()
        .unwrap();
    assert!(ssh_keygen.status.success(), "OpenSSH does not find the written entry");
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn changed_key_is_detected() {
    let a = Sshd::start();
    let b = Sshd::start();
    assert_ne!(a.host_key.fingerprint, b.host_key.fingerprint);
    let label_b_with_key_a = a.host_key.known_hosts_line("127.0.0.1", b.port);
    let t = ctx_with(decision_prompter(TrustDecision::Reject), std::slice::from_ref(&label_b_with_key_a));
    let err = wherry_sftp::connect(&key_site(&b, &b.client_key.private), &t.ctx).await.err().expect("must fail");
    assert!(matches!(err, Error::HostKeyRejected(_)), "{err:?}");
    assert!(!err.is_retryable());
    let info = t.prompter.last_host_key.lock().unwrap().clone().unwrap();
    assert_eq!(info.check, HostKeyCheck::Changed { old_fingerprint: a.host_key.fingerprint.clone() });
    assert_eq!(info.fingerprint_sha256, b.host_key.fingerprint);
    let log: String = t.ctx.log.since(0).iter().map(|l| l.text.clone() + "\n").collect();
    assert!(log.contains("HOST KEY CHANGED"), "{log}");
    let t = ctx_with(decision_prompter(TrustDecision::AcceptOnce), &[label_b_with_key_a]);
    let mut conn = wherry_sftp::connect(&key_site(&b, &b.client_key.private), &t.ctx).await.unwrap();
    conn.home().await.unwrap();
    assert_eq!(t.prompter.host_key_count(), 1);
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn reject_new_key() {
    let s = Sshd::start();
    let t = ctx_with(decision_prompter(TrustDecision::Reject), &[]);
    let err = wherry_sftp::connect(&key_site(&s, &s.client_key.private), &t.ctx).await.err().expect("must fail");
    assert!(matches!(err, Error::HostKeyRejected(_)), "{err:?}");
    assert_eq!(t.prompter.host_key_count(), 1);
    assert_eq!(std::fs::read_to_string(&t.known_hosts).unwrap(), "");
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn known_key_needs_no_prompt() {
    let s = Sshd::start();
    let t = trusting(s.known_hosts_line());
    wherry_sftp::connect(&key_site(&s, &s.client_key.private), &t.ctx).await.unwrap();
    assert_eq!(t.prompter.host_key_count(), 0);
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn hashed_known_hosts_entry_from_ssh_keygen() {
    let s = Sshd::start();
    let t = trusting(s.known_hosts_line());
    let out = Command::new("ssh-keygen").arg("-H").arg("-f").arg(&t.known_hosts).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(&t.known_hosts).unwrap();
    assert!(text.starts_with("|1|"), "{text}");
    wherry_sftp::connect(&key_site(&s, &s.client_key.private), &t.ctx).await.unwrap();
    assert_eq!(t.prompter.host_key_count(), 0);
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn revoked_key_is_rejected_without_prompt() {
    let s = Sshd::start();
    let t = ctx_with(
        decision_prompter(TrustDecision::AcceptAlways),
        &[format!("@revoked * {}", s.host_key.public_line), s.known_hosts_line()],
    );
    let err = wherry_sftp::connect(&key_site(&s, &s.client_key.private), &t.ctx).await.err().expect("must fail");
    assert!(matches!(err, Error::HostKeyRejected(_)), "{err:?}");
    assert_eq!(t.prompter.host_key_count(), 0);
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn cert_authority_lines_do_not_trust_keys() {
    let s = Sshd::start();
    let t = ctx_with(
        decision_prompter(TrustDecision::Reject),
        &[format!("@cert-authority * {}", s.host_key.public_line), "# comment".into(), "garbage line".into()],
    );
    let err = wherry_sftp::connect(&key_site(&s, &s.client_key.private), &t.ctx).await.err().expect("must fail");
    assert!(matches!(err, Error::HostKeyRejected(_)), "{err:?}");
    let info = t.prompter.last_host_key.lock().unwrap().clone().unwrap();
    assert_eq!(info.check, HostKeyCheck::New);
}
