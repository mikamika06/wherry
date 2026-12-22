use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::env::{self, ServerProcess};

pub const ROOT_USER: &str = "wherryadmin";
pub const ROOT_PASSWORD: &str = "wherry-test-password";

pub struct Minio {
    pub server: ServerProcess,
    pub port: u16,
    pub console_port: u16,
    pub endpoint: String,
    pub access_key: String,
    pub secret_key: String,
    pub region: String,
    pub tls: bool,
    pub cert_pem: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct MinioConfig {
    pub tls: bool,
    pub region: Option<String>,
}

pub fn binary() -> PathBuf {
    env::which("minio").unwrap_or_else(|| {
        panic!(
            "minio not found in {}/bin or PATH: run scripts/test-env.sh (or scripts/test-env/s3.sh) first",
            env::test_env().display()
        )
    })
}

fn http_get(port: u16, path: &str) -> String {
    let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) else { return String::new() };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if s.write_all(req.as_bytes()).is_err() {
        return String::new();
    }
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn api_ready(port: u16, region: Option<&str>) -> bool {
    if !http_get(port, "/minio/health/ready").starts_with("HTTP/1.1 200") {
        return false;
    }
    let probe = http_get(port, "/wherry-probe?location");
    let answered = probe.starts_with("HTTP/1.1 ") && !probe.starts_with("HTTP/1.1 503");
    answered && region.is_none_or(|r| probe.contains(&format!("<Region>{r}</Region>")))
}

fn write_self_signed(dir: &Path) -> String {
    std::fs::create_dir_all(dir).expect("certs dir");
    let names = vec!["127.0.0.1".to_string(), "localhost".to_string()];
    let certified = rcgen::generate_simple_self_signed(names).expect("self-signed certificate");
    let cert_pem = certified.cert.pem();
    std::fs::write(dir.join("public.crt"), &cert_pem).expect("write public.crt");
    std::fs::write(dir.join("private.key"), certified.signing_key.serialize_pem()).expect("write private.key");
    cert_pem
}

impl Minio {
    pub fn start() -> Minio {
        Minio::launch(MinioConfig::default())
    }

    pub fn start_tls() -> Minio {
        Minio::launch(MinioConfig { tls: true, ..MinioConfig::default() })
    }

    pub fn launch(config: MinioConfig) -> Minio {
        let bin = binary();
        let dir = tempfile::Builder::new().prefix("wherry-minio-").tempdir().expect("temp dir");
        let data = dir.path().join("data");
        let certs = dir.path().join("certs");
        std::fs::create_dir_all(&data).expect("data dir");
        std::fs::create_dir_all(&certs).expect("certs dir");
        let cert_pem = if config.tls { Some(write_self_signed(&certs)) } else { None };
        let port = env::free_port();
        let mut console_port = env::free_port();
        while console_port == port {
            console_port = env::free_port();
        }
        let mut cmd = Command::new(&bin);
        cmd.arg("server")
            .arg(&data)
            .arg("--address")
            .arg(format!("127.0.0.1:{port}"))
            .arg("--console-address")
            .arg(format!("127.0.0.1:{console_port}"))
            .arg("--certs-dir")
            .arg(&certs)
            .env("MINIO_ROOT_USER", ROOT_USER)
            .env("MINIO_ROOT_PASSWORD", ROOT_PASSWORD)
            .env("MINIO_UPDATE", "off")
            .env("MINIO_CI_CD", "1")
            .env_remove("MINIO_REGION")
            .env_remove("MINIO_SITE_REGION");
        let region = config.region.clone().unwrap_or_else(|| "us-east-1".to_string());
        if let Some(r) = &config.region {
            cmd.env("MINIO_SITE_REGION", r);
        }
        let server = ServerProcess::spawn("minio", cmd, port, dir);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let ready = if config.tls {
                server.log().contains("API: https://")
            } else {
                api_ready(port, config.region.as_deref())
            };
            if ready {
                break;
            }
            if Instant::now() > deadline {
                panic!("MinIO on 127.0.0.1:{port} did not become ready within 30 s; log:\n{}", server.log());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let scheme = if config.tls { "https" } else { "http" };
        Minio {
            server,
            port,
            console_port,
            endpoint: format!("{scheme}://127.0.0.1:{port}"),
            access_key: ROOT_USER.to_string(),
            secret_key: ROOT_PASSWORD.to_string(),
            region,
            tls: config.tls,
            cert_pem,
        }
    }

    pub fn pid(&self) -> u32 {
        self.server.pid()
    }

    pub fn addr(&self) -> std::net::SocketAddr {
        std::net::SocketAddr::from(([127, 0, 0, 1], self.port))
    }

    pub fn log(&self) -> String {
        self.server.log()
    }
}

pub fn shared() -> Arc<Minio> {
    static SHARED: Mutex<Weak<Minio>> = Mutex::new(Weak::new());
    let mut guard = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = guard.upgrade() {
        return m;
    }
    let m = Arc::new(Minio::start());
    *guard = Arc::downgrade(&m);
    m
}
