#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use wherry_core::{AuthKind, AutoPrompter, Backend, ConnectCtx, Protocol, Secret, Site, TrustDecision, TrustStore};
use wherry_testkit::asyncssh::AsyncSshServer;
use wherry_testkit::sshd::Sshd;

pub struct TestCtx {
    pub ctx: ConnectCtx,
    pub prompter: Arc<AutoPrompter>,
    pub known_hosts: PathBuf,
    pub dir: tempfile::TempDir,
}

pub fn ctx_with(prompter: AutoPrompter, known_lines: &[String]) -> TestCtx {
    let dir = tempfile::tempdir().unwrap();
    let known_hosts = dir.path().join("known_hosts");
    let mut text = String::new();
    for l in known_lines {
        text.push_str(l);
        text.push('\n');
    }
    std::fs::write(&known_hosts, text).unwrap();
    let prompter = Arc::new(prompter);
    let mut ctx = ConnectCtx::for_tests(prompter.clone(), Some(known_hosts.clone()));
    ctx.timeout = Duration::from_secs(20);
    TestCtx { ctx, prompter, known_hosts, dir }
}

pub fn trusting(line: String) -> TestCtx {
    ctx_with(AutoPrompter::reject_all(), &[line])
}

pub fn fresh_trust(ctx: &ConnectCtx) -> ConnectCtx {
    let mut c = ctx.clone();
    c.trust = Arc::new(TrustStore::in_memory());
    c
}

pub fn key_site(s: &Sshd, key: &Path) -> Site {
    Site {
        name: "sshd".into(),
        protocol: Protocol::Sftp,
        host: "127.0.0.1".into(),
        port: s.port,
        user: s.user.clone(),
        auth: AuthKind::KeyFile,
        key_file: Some(key.to_path_buf()),
        ..Site::default()
    }
}

pub fn password_site(s: &AsyncSshServer, auth: AuthKind, password: Option<&str>) -> Site {
    Site {
        name: "asyncssh".into(),
        protocol: Protocol::Sftp,
        host: "127.0.0.1".into(),
        port: s.port,
        user: s.user.clone(),
        auth,
        secret: password.map(Secret::new),
        ..Site::default()
    }
}

pub async fn connect_sshd(s: &Sshd) -> Box<dyn Backend> {
    let t = trusting(s.known_hosts_line());
    let site = key_site(s, &s.client_key.private);
    match wherry_sftp::connect(&site, &t.ctx).await {
        Ok(b) => b,
        Err(e) => panic!("connect failed: {e}\nsshd log:\n{}", s.log()),
    }
}

pub fn remote(p: &Path) -> String {
    p.to_str().unwrap().replace('\\', "/")
}

pub fn pseudo_random(size: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(size + 8);
    while out.len() < size {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(size);
    out
}

pub fn write_random_file(path: &Path, size: u64, seed: u64) {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut x = seed | 1;
    let mut written = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    while written < size {
        for chunk in buf.chunks_mut(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let b = x.to_le_bytes();
            chunk.copy_from_slice(&b[..chunk.len()]);
        }
        let n = ((size - written) as usize).min(buf.len());
        f.write_all(&buf[..n]).unwrap();
        written += n as u64;
    }
    f.flush().unwrap();
}

pub fn sha256_file(path: &Path) -> String {
    use std::io::Read;
    let mut f = std::fs::File::open(path).unwrap();
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    hex::encode(h.finalize())
}

pub fn sha256(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub fn decision_prompter(d: TrustDecision) -> AutoPrompter {
    AutoPrompter::new(d, TrustDecision::Reject)
}
