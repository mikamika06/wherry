use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::env::{self, ServerProcess};

pub const SSHD: &str = "/usr/sbin/sshd";
pub const KEY_PASSPHRASE: &str = "wherry test passphrase";

#[derive(Clone, Debug)]
pub struct KeyPair {
    pub private: PathBuf,
    pub public_line: String,
    pub key_type: String,
    pub fingerprint: String,
}

impl KeyPair {
    pub fn known_hosts_line(&self, host: &str, port: u16) -> String {
        let label = if port == 22 { host.to_string() } else { format!("[{host}]:{port}") };
        format!("{label} {}", self.public_line)
    }
}

fn run(cmd: &mut Command, what: &str) -> String {
    let out =
        cmd.stdin(Stdio::null()).output().unwrap_or_else(|e| panic!("{what}: {e}; run scripts/test-env.sh first"));
    assert!(
        out.status.success(),
        "{what} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn generate_key(dir: &Path, name: &str, args: &[&str], passphrase: &str) -> KeyPair {
    let private = dir.join(name);
    let keygen = env::require("ssh-keygen");
    let mut cmd = Command::new(&keygen);
    cmd.args(["-q", "-C", "wherry-test", "-N", passphrase, "-f"]).arg(&private).args(args);
    run(&mut cmd, "ssh-keygen");
    let pub_path = dir.join(format!("{name}.pub"));
    let public = std::fs::read_to_string(&pub_path).expect("public key");
    let mut fields = public.split_whitespace();
    let key_type = fields.next().expect("key type").to_string();
    let blob = fields.next().expect("key blob").to_string();
    let listing = run(Command::new(&keygen).arg("-lf").arg(&pub_path), "ssh-keygen -lf");
    let fingerprint = listing.split_whitespace().nth(1).expect("fingerprint").to_string();
    KeyPair { private, public_line: format!("{key_type} {blob}"), key_type, fingerprint }
}

pub fn current_user() -> String {
    let out = Command::new("id").arg("-un").output().expect("id -un");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn is_root() -> bool {
    let out = Command::new("id").arg("-u").output().expect("id -u");
    String::from_utf8_lossy(&out.stdout).trim() == "0"
}

#[derive(Clone, Debug, Default)]
pub struct SshdOptions {
    pub host_key: Option<KeyPair>,
    pub extra_config: Vec<String>,
}

pub struct Sshd {
    pub server: ServerProcess,
    pub port: u16,
    pub user: String,
    pub data: PathBuf,
    pub host_key: KeyPair,
    pub client_key: KeyPair,
    pub client_key_encrypted: KeyPair,
    pub client_key_rsa_pem: KeyPair,
    pub client_key_ecdsa_pkcs8: KeyPair,
    pub unauthorized_key: KeyPair,
}

impl Sshd {
    pub fn start() -> Sshd {
        Self::start_with(SshdOptions::default())
    }

    pub fn start_with(opts: SshdOptions) -> Sshd {
        assert!(
            Path::new(SSHD).is_file(),
            "{SSHD} is missing: install OpenSSH server (apt-get install -y openssh-server) and run scripts/test-env.sh"
        );
        let dir = tempfile::Builder::new().prefix("wherry-sshd").tempdir().expect("temp dir");
        let root = env::real_path(dir.path());
        let keys = root.join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        let host_key =
            opts.host_key.clone().unwrap_or_else(|| generate_key(&keys, "host_ed25519", &["-t", "ed25519"], ""));
        let client_key = generate_key(&keys, "client_ed25519", &["-t", "ed25519"], "");
        let client_key_encrypted = generate_key(&keys, "client_ed25519_enc", &["-t", "ed25519"], KEY_PASSPHRASE);
        let client_key_rsa_pem = generate_key(&keys, "client_rsa_pem", &["-t", "rsa", "-b", "2048", "-m", "PEM"], "");
        let client_key_ecdsa_pkcs8 =
            generate_key(&keys, "client_ecdsa_pkcs8", &["-t", "ecdsa", "-b", "256", "-m", "PKCS8"], "");
        let unauthorized_key = generate_key(&keys, "stranger_ed25519", &["-t", "ed25519"], "");
        let authorized: String = [&client_key, &client_key_encrypted, &client_key_rsa_pem, &client_key_ecdsa_pkcs8]
            .iter()
            .map(|k| format!("{}\n", k.public_line))
            .collect();
        std::fs::write(root.join("authorized_keys"), authorized).unwrap();
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let port = env::free_port();
        let mut config = vec![
            format!("Port {port}"),
            "ListenAddress 127.0.0.1".into(),
            "AddressFamily inet".into(),
            format!("HostKey {}", host_key.private.display()),
            format!("PidFile {}", root.join("sshd.pid").display()),
            format!("AuthorizedKeysFile {}", root.join("authorized_keys").display()),
            "UsePAM no".into(),
            "StrictModes no".into(),
            "PubkeyAuthentication yes".into(),
            "PasswordAuthentication no".into(),
            "KbdInteractiveAuthentication no".into(),
            "UseDNS no".into(),
            "MaxStartups 100:30:200".into(),
            "MaxSessions 64".into(),
            "MaxAuthTries 20".into(),
            "LogLevel VERBOSE".into(),
            "Subsystem sftp internal-sftp".into(),
        ];
        if is_root() {
            config.push("PermitRootLogin prohibit-password".into());
        }
        config.extend(opts.extra_config.iter().cloned());
        let config_path = root.join("sshd_config");
        std::fs::write(&config_path, config.join("\n") + "\n").unwrap();
        let mut cmd = Command::new(SSHD);
        cmd.arg("-D").arg("-e").arg("-f").arg(&config_path);
        let server = ServerProcess::spawn("sshd", cmd, port, dir);
        Sshd {
            server,
            port,
            user: current_user(),
            data,
            host_key,
            client_key,
            client_key_encrypted,
            client_key_rsa_pem,
            client_key_ecdsa_pkcs8,
            unauthorized_key,
        }
    }

    pub fn known_hosts_line(&self) -> String {
        self.host_key.known_hosts_line("127.0.0.1", self.port)
    }

    pub fn start_agent(&self) -> SshAgent {
        SshAgent::start(&[&self.client_key.private])
    }

    pub fn log(&self) -> String {
        self.server.log()
    }
}

pub struct SshAgent {
    pub sock: PathBuf,
    child: Option<Child>,
    _dir: tempfile::TempDir,
}

impl SshAgent {
    pub fn start(keys: &[&Path]) -> SshAgent {
        let dir = tempfile::Builder::new().prefix("wagent").tempdir().expect("temp dir");
        let sock = dir.path().join("agent.sock");
        let child = Command::new(env::require("ssh-agent"))
            .arg("-D")
            .arg("-a")
            .arg(&sock)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("failed to start ssh-agent: {e}; run scripts/test-env.sh first"));
        let agent = SshAgent { sock, child: Some(child), _dir: dir };
        let start = Instant::now();
        while !agent.sock.exists() {
            assert!(start.elapsed() < Duration::from_secs(10), "ssh-agent did not create {}", agent.sock.display());
            std::thread::sleep(Duration::from_millis(20));
        }
        for key in keys {
            let mut cmd = Command::new(env::require("ssh-add"));
            cmd.env("SSH_AUTH_SOCK", &agent.sock).arg(key);
            run(&mut cmd, "ssh-add");
        }
        agent
    }

    pub fn pid(&self) -> u32 {
        self.child.as_ref().map(|c| c.id()).unwrap_or(0)
    }
}

impl Drop for SshAgent {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
