use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use wherry_app::connect::ProtocolConnector;
use wherry_app::sites::SiteStore;
use wherry_app::sites::secrets::MemorySecretStore;
use wherry_core::{AuthKind, ConnectCtx, Connector, Protocol, Secret, Site};
use wherry_testkit::minio::Minio;
use wherry_testkit::sshd::Sshd;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut v = vec![0u8; len];
        for chunk in v.chunks_mut(8) {
            let x = self.next().to_le_bytes();
            chunk.copy_from_slice(&x[..chunk.len()]);
        }
        v
    }
}

fn write_tree(root: &Path, files: usize, total_mib: usize) -> u64 {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let dirs = ["css", "js", "img/products", "img/team", "fonts", "docs", "video"];
    let exts = ["css", "js", "jpg", "png", "woff2", "pdf", "mp4"];
    let per_file = total_mib * 1024 * 1024 / files.max(1);
    let mut written = 0u64;
    for i in 0..files {
        let d = i % dirs.len();
        let dir = root.join(dirs[d]);
        std::fs::create_dir_all(&dir).unwrap();
        let len = per_file / 2 + (rng.next() as usize % per_file.max(1));
        let name = format!("{}-{:03}.{}", dirs[d].rsplit('/').next().unwrap(), i, exts[d]);
        std::fs::write(dir.join(name), rng.bytes(len)).unwrap();
        written += len as u64;
    }
    std::fs::write(root.join("index.html"), "<!doctype html><title>Shop</title>\n").unwrap();
    std::fs::write(root.join("robots.txt"), "User-agent: *\nAllow: /\n").unwrap();
    written
}

#[tokio::main]
async fn main() {
    let work = PathBuf::from(std::env::args().nth(1).expect("usage: demo_servers WORKDIR [FILES] [MIB]"));
    let files: usize = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(400);
    let mib: usize = std::env::args().nth(3).and_then(|s| s.parse().ok()).unwrap_or(1200);
    std::fs::create_dir_all(&work).unwrap();
    let stop = work.join("stop");
    let _ = std::fs::remove_file(&stop);

    let local = work.join("local");
    let project = local.join("shop-website");
    if !project.exists() {
        let n = write_tree(&project, files, mib);
        eprintln!("wrote {files} files, {} MiB, into {}", n / (1024 * 1024), project.display());
    }
    std::fs::create_dir_all(local.join("Documents")).unwrap();
    std::fs::write(local.join("notes.txt"), "deploy checklist\n").unwrap();

    let sshd = Sshd::start();
    std::fs::create_dir_all(sshd.data.join("www")).unwrap();
    std::fs::create_dir_all(sshd.data.join("logs")).unwrap();
    std::fs::write(sshd.data.join("logs/access.log"), "127.0.0.1 GET /\n").unwrap();
    std::fs::write(sshd.data.join("README.txt"), "staging server\n").unwrap();

    let minio = Minio::start();
    let s3 = Site {
        protocol: Protocol::S3,
        host: minio.endpoint.clone(),
        user: minio.access_key.clone(),
        secret: Some(Secret::new(minio.secret_key.clone())),
        s3_region: minio.region.clone(),
        ..Site::default()
    };
    let ctx = ConnectCtx::auto_accept();
    let mut b = ProtocolConnector.connect(&s3, &ctx).await.expect("connect to MinIO");
    for bucket in ["shop-backups", "shop-media", "logs-archive"] {
        b.mkdir(&format!("/{bucket}")).await.expect("create bucket");
    }
    let mut rng = Rng(42);
    for (key, len) in [
        ("2026-12-20/db.sql.gz", 3_400_000usize),
        ("2026-12-21/db.sql.gz", 3_600_000),
        ("2026-12-22/db.sql.gz", 3_700_000),
    ] {
        let data = rng.bytes(len);
        let mut src = &data[..];
        b.upload(&format!("/shop-backups/{key}"), 0, len as u64, &mut src, &mut |_| {}).await.expect("seed object");
    }

    let config = work.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let mut store = SiteStore::load_with(&config.join("sites.json"), Arc::new(MemorySecretStore::new()));
    store.sites.clear();
    store.upsert(Site {
        name: "Staging server".into(),
        folder: "Shop".into(),
        protocol: Protocol::Sftp,
        host: "127.0.0.1".into(),
        port: sshd.port,
        user: sshd.user.clone(),
        auth: AuthKind::KeyFile,
        key_file: Some(sshd.client_key.private.clone()),
        remote_dir: sshd.data.display().to_string(),
        local_dir: local.display().to_string(),
        ..Site::default()
    });
    store.upsert(Site {
        name: "Backups (MinIO)".into(),
        folder: "Shop".into(),
        protocol: Protocol::S3,
        host: "127.0.0.1".into(),
        port: minio.port,
        insecure_http: true,
        user: minio.access_key.clone(),
        auth: AuthKind::Ask,
        s3_region: minio.region.clone(),
        local_dir: local.display().to_string(),
        ..Site::default()
    });
    store.save().expect("save sites");

    let env = format!(
        "SFTP_PORT={}\nSFTP_USER={}\nSFTP_DATA={}\nSFTP_KEY={}\nS3_ENDPOINT={}\nS3_KEY={}\nS3_SECRET={}\nLOCAL={}\nCONFIG={}\nSSHD_PID={}\nMINIO_PID={}\n",
        sshd.port,
        sshd.user,
        sshd.data.display(),
        sshd.client_key.private.display(),
        minio.endpoint,
        minio.access_key,
        minio.secret_key,
        local.display(),
        config.display(),
        sshd.server.pid(),
        minio.pid(),
    );
    std::fs::write(work.join("demo.env"), env).unwrap();
    eprintln!("demo servers ready; touch {} to stop", stop.display());
    while !stop.exists() {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    eprintln!("stopping demo servers");
}
