use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::env::{self, ServerProcess};
use crate::sshd::KeyPair;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordMode {
    Password,
    KeyboardInteractive,
    Both,
}

impl PasswordMode {
    fn arg(self) -> &'static str {
        match self {
            PasswordMode::Password => "password",
            PasswordMode::KeyboardInteractive => "kbdint",
            PasswordMode::Both => "both",
        }
    }
}

#[derive(Clone, Debug)]
pub struct AsyncSshOptions {
    pub mode: PasswordMode,
    pub check_file: bool,
    pub limits: bool,
    pub max_read: Option<u32>,
    pub user: String,
    pub password: String,
}

impl Default for AsyncSshOptions {
    fn default() -> Self {
        AsyncSshOptions {
            mode: PasswordMode::Both,
            check_file: false,
            limits: true,
            max_read: None,
            user: "wherry".into(),
            password: "s3cret pass".into(),
        }
    }
}

pub struct AsyncSshServer {
    pub server: ServerProcess,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub root: PathBuf,
    pub host_key: KeyPair,
}

pub fn script() -> PathBuf {
    env::project_root().join("crates/wherry-testkit/servers/asyncssh_server.py")
}

const GENERATE_KEY: &str = "import sys, asyncssh; k = asyncssh.generate_private_key('ssh-ed25519', comment='wherry-test'); k.write_private_key(sys.argv[1]); print(k.export_public_key('openssh').decode().strip()); print(k.get_fingerprint('sha256'))";

pub fn generate_host_key(python: &Path, dir: &Path, name: &str) -> KeyPair {
    let private = dir.join(name);
    let out = Command::new(python)
        .arg("-c")
        .arg(GENERATE_KEY)
        .arg(&private)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|e| panic!("{}: {e}; run scripts/test-env.sh first", python.display()));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "generating an ed25519 host key with asyncssh failed: {stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut lines = stdout.lines();
    let public = lines.next().expect("public key line");
    let fingerprint = lines.next().expect("fingerprint line").trim().to_string();
    let mut fields = public.split_whitespace();
    let key_type = fields.next().expect("key type").to_string();
    let blob = fields.next().expect("key blob").to_string();
    KeyPair { private, public_line: format!("{key_type} {blob}"), key_type, fingerprint }
}

impl AsyncSshServer {
    pub fn start(mode: PasswordMode) -> AsyncSshServer {
        Self::start_with(AsyncSshOptions { mode, ..AsyncSshOptions::default() })
    }

    pub fn start_with(opts: AsyncSshOptions) -> AsyncSshServer {
        let python = env::venv_python();
        let check = env::python_check(&python, "import asyncssh");
        assert!(
            check.is_ok(),
            "asyncssh is not installed in {}: run scripts/test-env.sh first\n{}",
            python.display(),
            check.unwrap_err()
        );
        let dir = tempfile::Builder::new().prefix("wherry-asyncssh").tempdir().expect("temp dir");
        let base = env::real_path(dir.path());
        let keys = base.join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        let host_key = generate_host_key(&python, &keys, "host_ed25519");
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let port = env::free_port();
        let mut cmd = Command::new(&python);
        cmd.arg(script())
            .arg("--port")
            .arg(port.to_string())
            .arg("--root")
            .arg(&root)
            .arg("--user")
            .arg(&opts.user)
            .arg("--password")
            .arg(&opts.password)
            .arg("--host-key")
            .arg(&host_key.private)
            .arg("--mode")
            .arg(opts.mode.arg());
        if opts.check_file {
            cmd.arg("--check-file");
        }
        if !opts.limits {
            cmd.arg("--no-limits");
        }
        if let Some(n) = opts.max_read {
            cmd.arg("--max-read").arg(n.to_string());
        }
        let server = ServerProcess::spawn("asyncssh", cmd, port, dir);
        AsyncSshServer { server, port, user: opts.user, password: opts.password, root, host_key }
    }

    pub fn known_hosts_line(&self) -> String {
        self.host_key.known_hosts_line("127.0.0.1", self.port)
    }

    pub fn log(&self) -> String {
        self.server.log()
    }
}
