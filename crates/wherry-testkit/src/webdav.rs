use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::env::{ServerProcess, free_port, project_root, require, venv_python};

pub const USER: &str = "wherry";
pub const PASSWORD: &str = "dav pass+1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DavAuth {
    Basic,
    Digest,
}

#[derive(Clone, Debug, Default)]
pub struct RcloneOpts {
    pub tls: bool,
    pub etag_hash: Option<String>,
    pub base_url: Option<String>,
    pub extra_args: Vec<String>,
}

pub struct DavServer {
    pub process: ServerProcess,
    pub root: PathBuf,
    pub base_path: String,
    pub tls: bool,
    pub cert_der: Option<Vec<u8>>,
    pub user: String,
    pub password: String,
}

impl DavServer {
    pub fn port(&self) -> u16 {
        self.process.port
    }

    pub fn pid(&self) -> u32 {
        self.process.pid()
    }

    pub fn url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let base = if self.base_path == "/" { String::new() } else { self.base_path.clone() };
        format!("{scheme}://127.0.0.1:{}{base}/", self.port())
    }

    pub fn remote(&self, rel: &str) -> String {
        let rel = rel.trim_start_matches('/');
        if self.base_path == "/" { format!("/{rel}") } else { format!("{}/{rel}", self.base_path) }
    }

    pub fn local(&self, rel: &str) -> PathBuf {
        let mut p = self.root.clone();
        for part in rel.split('/').filter(|s| !s.is_empty()) {
            p.push(part);
        }
        p
    }

    pub fn log(&self) -> String {
        self.process.log()
    }
}

pub struct SelfSignedCert {
    pub cert_pem: String,
    pub key_pem: String,
    pub cert_der: Vec<u8>,
}

pub fn self_signed_cert() -> SelfSignedCert {
    let ck = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string(), "localhost".to_string()])
        .expect("generate a self-signed certificate");
    SelfSignedCert {
        cert_pem: ck.cert.pem(),
        key_pem: ck.signing_key.serialize_pem(),
        cert_der: ck.cert.der().to_vec(),
    }
}

fn launch(
    name: &str,
    hint: &str,
    build: &dyn Fn(&Path, &Path, u16) -> Command,
    ready: &dyn Fn(&str, u16) -> bool,
) -> (ServerProcess, PathBuf) {
    let mut last = String::new();
    for _ in 0..4 {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("data");
        std::fs::create_dir_all(&root).expect("create server data dir");
        let port = free_port();
        let cmd = build(dir.path(), &root, port);
        let server = ServerProcess::spawn(name, cmd, port, dir);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let log = server.log();
            if ready(&log, port) {
                return (server, root);
            }
            if log.to_ascii_lowercase().contains("address already in use") || Instant::now() > deadline {
                last = log;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    panic!("{name} did not start ({hint}); last log:\n{last}");
}

pub fn rclone(opts: RcloneOpts) -> DavServer {
    let bin = require("rclone");
    let cert = opts.tls.then(self_signed_cert);
    let build = |dir: &Path, root: &Path, port: u16| {
        std::fs::write(dir.join("rclone.conf"), "").expect("rclone config");
        let mut cmd = Command::new(&bin);
        cmd.arg("serve")
            .arg("webdav")
            .arg(root)
            .arg("--addr")
            .arg(format!("127.0.0.1:{port}"))
            .arg("--user")
            .arg(USER)
            .arg("--pass")
            .arg(PASSWORD)
            .arg("--config")
            .arg(dir.join("rclone.conf"))
            .arg("--cache-dir")
            .arg(dir.join("cache"))
            .arg("--log-level")
            .arg("INFO");
        if let Some(c) = &cert {
            std::fs::write(dir.join("cert.pem"), &c.cert_pem).expect("write cert");
            std::fs::write(dir.join("key.pem"), &c.key_pem).expect("write key");
            cmd.arg("--cert").arg(dir.join("cert.pem")).arg("--key").arg(dir.join("key.pem"));
        }
        if let Some(h) = &opts.etag_hash {
            cmd.arg("--etag-hash").arg(h);
        }
        if let Some(b) = &opts.base_url {
            cmd.arg("--baseurl").arg(b);
        }
        cmd.args(&opts.extra_args);
        cmd
    };
    let ready = |log: &str, port: u16| log.contains("Server started on") && log.contains(&format!("127.0.0.1:{port}/"));
    let (process, root) = launch("rclone-webdav", "run scripts/test-env.sh to install rclone", &build, &ready);
    let base_path = match &opts.base_url {
        Some(b) => format!("/{}", b.trim_matches('/')),
        None => "/".to_string(),
    };
    DavServer {
        process,
        root,
        base_path,
        tls: opts.tls,
        cert_der: cert.map(|c| c.cert_der),
        user: USER.to_string(),
        password: PASSWORD.to_string(),
    }
}

pub fn wsgidav(auth: DavAuth) -> DavServer {
    let python = venv_python();
    let script = project_root().join("crates/wherry-testkit/servers/wsgidav_server.py");
    let build = |_dir: &Path, root: &Path, port: u16| {
        let mut cmd = Command::new(&python);
        cmd.arg(&script)
            .arg("--port")
            .arg(port.to_string())
            .arg("--root")
            .arg(root)
            .arg("--share")
            .arg("/dav")
            .arg("--user")
            .arg(USER)
            .arg("--password")
            .arg(PASSWORD)
            .arg("--auth")
            .arg(match auth {
                DavAuth::Basic => "basic",
                DavAuth::Digest => "digest",
            });
        cmd
    };
    let ready = |log: &str, port: u16| log.contains(&format!("wsgidav listening on 127.0.0.1:{port}"));
    let (process, root) = launch("wsgidav", "run scripts/test-env.sh to install wsgidav into the venv", &build, &ready);
    DavServer {
        process,
        root,
        base_path: "/dav".to_string(),
        tls: false,
        cert_der: None,
        user: USER.to_string(),
        password: PASSWORD.to_string(),
    }
}
