use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wherry_core::{AuthKind, FtpMode, Protocol, Secret, Site};

use crate::env::{self, ServerProcess};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FtpTls {
    None,
    Explicit,
    Implicit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FtpHash {
    None,
    Hash,
    XCommands,
}

#[derive(Clone, Debug)]
pub struct FtpdOptions {
    pub tls: FtpTls,
    pub anonymous: bool,
    pub mlst: bool,
    pub epsv: bool,
    pub masquerade: Option<String>,
    pub hash: FtpHash,
    pub require_tls_reuse: bool,
    pub tls12_only: bool,
    pub passive_ports: Option<(u16, u16)>,
    pub advertise_auth: bool,
}

impl FtpdOptions {
    pub fn new(tls: FtpTls) -> Self {
        FtpdOptions {
            tls,
            anonymous: false,
            mlst: true,
            epsv: true,
            masquerade: None,
            hash: FtpHash::None,
            require_tls_reuse: tls != FtpTls::None,
            tls12_only: false,
            passive_ports: None,
            advertise_auth: true,
        }
    }
}

pub struct Ftpd {
    pub server: ServerProcess,
    pub tls: FtpTls,
    pub user: String,
    pub password: String,
    pub root: PathBuf,
    pub cert_fingerprint: Option<String>,
}

const CONTROL_RANGE: (u16, u16) = (20000, 24999);
const PASSIVE_RANGE: (u16, u16) = (25000, 31999);

fn control_port() -> u16 {
    static NEXT: OnceLock<AtomicU32> = OnceLock::new();
    let span = (CONTROL_RANGE.1 - CONTROL_RANGE.0 + 1) as u32;
    let next = NEXT.get_or_init(|| {
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        AtomicU32::new((seed ^ std::process::id().wrapping_mul(2654435761)) % span)
    });
    for _ in 0..span {
        let port = CONTROL_RANGE.0 + (next.fetch_add(1, Ordering::Relaxed) % span) as u16;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port in {}-{}", CONTROL_RANGE.0, CONTROL_RANGE.1);
}

fn check_python() {
    static CHECKED: OnceLock<()> = OnceLock::new();
    CHECKED.get_or_init(|| {
        let py = env::venv_python();
        let check = env::python_check(&py, "import pyftpdlib, OpenSSL, cryptography");
        assert!(
            check.is_ok(),
            "pyftpdlib, pyOpenSSL or cryptography is missing in {}: run scripts/test-env.sh\n{}",
            py.display(),
            check.unwrap_err()
        );
    });
}

impl Ftpd {
    pub fn plain() -> Ftpd {
        Ftpd::start(FtpdOptions::new(FtpTls::None))
    }

    pub fn explicit() -> Ftpd {
        Ftpd::start(FtpdOptions::new(FtpTls::Explicit))
    }

    pub fn implicit() -> Ftpd {
        Ftpd::start(FtpdOptions::new(FtpTls::Implicit))
    }

    pub fn start(opts: FtpdOptions) -> Ftpd {
        check_python();
        let mut last_log = String::new();
        for _ in 0..8 {
            match Ftpd::try_start(&opts) {
                Ok(f) => return f,
                Err(log) => last_log = log,
            }
        }
        panic!("ftpd did not start after 8 attempts; last log:\n{last_log}");
    }

    fn try_start(opts: &FtpdOptions) -> Result<Ftpd, String> {
        let dir = tempfile::Builder::new().prefix("wherry-ftpd-").tempdir().expect("temp dir");
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).expect("ftp root");
        let user = "wherry".to_string();
        let password = "w-test-pass".to_string();
        let port = control_port();
        let script = env::project_root().join("crates/wherry-testkit/servers/ftpd.py");
        let cert = dir.path().join("cert.pem");
        let der = dir.path().join("cert.der");
        let mut cmd = Command::new(env::venv_python());
        cmd.arg(&script)
            .arg("--port")
            .arg(port.to_string())
            .arg("--root")
            .arg(&root)
            .arg("--user")
            .arg(&user)
            .arg("--password")
            .arg(&password)
            .arg("--hash")
            .arg(match opts.hash {
                FtpHash::None => "none",
                FtpHash::Hash => "hash",
                FtpHash::XCommands => "x",
            });
        if opts.tls != FtpTls::None {
            cmd.arg("--tls")
                .arg(if opts.tls == FtpTls::Explicit { "explicit" } else { "implicit" })
                .arg("--cert")
                .arg(&cert)
                .arg("--key")
                .arg(dir.path().join("key.pem"))
                .arg("--cert-der")
                .arg(&der);
            if opts.require_tls_reuse {
                cmd.arg("--require-reuse");
            }
            if opts.tls12_only {
                cmd.arg("--tls-max").arg("1.2");
            }
        }
        if std::env::var_os("WHERRY_FTPD_DEBUG").is_some() {
            cmd.arg("--debug");
        }
        if !opts.advertise_auth {
            cmd.arg("--hide-auth-feat");
        }
        if opts.anonymous {
            cmd.arg("--anonymous");
        }
        if !opts.mlst {
            cmd.arg("--no-mlst");
        }
        if !opts.epsv {
            cmd.arg("--no-epsv");
        }
        if let Some(m) = &opts.masquerade {
            cmd.arg("--masquerade").arg(m);
        }
        let (lo, hi) = opts.passive_ports.unwrap_or(PASSIVE_RANGE);
        cmd.arg("--passive-ports").arg(format!("{lo}-{hi}"));
        let server = ServerProcess::spawn("ftpd", cmd, port, dir);
        let ready = format!("listening on 127.0.0.1:{port} ");
        let start = Instant::now();
        loop {
            let log = server.log();
            if log.contains(&ready) {
                break;
            }
            if log.contains("Traceback") || start.elapsed() > Duration::from_secs(30) {
                return Err(log);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let cert_fingerprint = (opts.tls != FtpTls::None).then(|| {
            let bytes = std::fs::read(&der).unwrap_or_else(|e| panic!("reading {}: {e}", der.display()));
            wherry_core::tls::fingerprint(&bytes)
        });
        Ok(Ftpd { server, tls: opts.tls, user, password, root, cert_fingerprint })
    }

    pub fn port(&self) -> u16 {
        self.server.port
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn protocol(&self) -> Protocol {
        match self.tls {
            FtpTls::None => Protocol::Ftp,
            FtpTls::Explicit => Protocol::Ftpes,
            FtpTls::Implicit => Protocol::Ftps,
        }
    }

    pub fn site(&self, mode: FtpMode) -> Site {
        Site {
            name: format!("test ftpd {}", self.port()),
            protocol: self.protocol(),
            host: "127.0.0.1".to_string(),
            port: self.port(),
            user: self.user.clone(),
            auth: AuthKind::Password,
            secret: Some(Secret::new(self.password.clone())),
            ftp_mode: mode,
            ..Site::default()
        }
    }

    pub fn log(&self) -> String {
        self.server.log()
    }

    pub fn data_tls_sessions(&self) -> (usize, usize) {
        let log = self.log();
        let resumed = log.lines().filter(|l| l.starts_with("data-tls reused=1")).count();
        let fresh = log.lines().filter(|l| l.starts_with("data-tls reused=0")).count();
        (resumed, fresh)
    }
}
