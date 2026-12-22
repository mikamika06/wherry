#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt};
use wherry_core::local::LocalBackend;
use wherry_core::{Backend, Caps, Checksum, ConnectCtx, Connector, Entry, Error, HashKind, Protocol, Result, Site};
use wherry_xfer::*;

#[derive(Default)]
pub struct Faults {
    pub connects: AtomicUsize,
    pub fail_connects: AtomicUsize,
    pub open: AtomicUsize,
    pub max_open: AtomicUsize,
    pub closed: AtomicUsize,
    pub dropped: AtomicUsize,
    pub ops: AtomicUsize,
    pub max_ops: AtomicUsize,
    pub transfers: AtomicUsize,
    pub max_transfers: AtomicUsize,
    pub fail_after: AtomicU64,
    pub fail_transfers: AtomicUsize,
    pub wrong_checksum: AtomicBool,
    pub latency_us: AtomicU64,
    pub chunk_delay_us: AtomicU64,
    pub no_resume: AtomicBool,
    pub stats: AtomicUsize,
    pub mkdirs: AtomicUsize,
    pub lists: AtomicUsize,
    pub set_mtimes: AtomicUsize,
    pub sources: Mutex<Vec<String>>,
}

impl Faults {
    pub fn new() -> Arc<Faults> {
        let f = Faults::default();
        f.fail_after.store(u64::MAX, Ordering::SeqCst);
        Arc::new(f)
    }

    pub fn fail_next_after(&self, bytes: u64) {
        self.fail_after.store(bytes, Ordering::SeqCst);
    }

    fn take_fail_after(&self) -> u64 {
        self.fail_after.swap(u64::MAX, Ordering::SeqCst)
    }

    fn take_counter(c: &AtomicUsize) -> bool {
        loop {
            let v = c.load(Ordering::SeqCst);
            if v == 0 {
                return false;
            }
            if c.compare_exchange(v, v - 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                return true;
            }
        }
    }
}

fn bump_max(cur: &AtomicUsize, max: &AtomicUsize) {
    let v = cur.fetch_add(1, Ordering::SeqCst) + 1;
    max.fetch_max(v, Ordering::SeqCst);
}

struct OpGuard {
    f: Arc<Faults>,
}

impl Drop for OpGuard {
    fn drop(&mut self) {
        self.f.ops.fetch_sub(1, Ordering::SeqCst);
    }
}

struct TransferGuard {
    f: Arc<Faults>,
}

impl Drop for TransferGuard {
    fn drop(&mut self) {
        self.f.transfers.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct FaultBackend {
    inner: LocalBackend,
    f: Arc<Faults>,
}

impl FaultBackend {
    async fn op(&self) -> OpGuard {
        bump_max(&self.f.ops, &self.f.max_ops);
        let l = self.f.latency_us.load(Ordering::SeqCst);
        if l > 0 {
            tokio::time::sleep(Duration::from_micros(l)).await;
        }
        OpGuard { f: self.f.clone() }
    }

    fn transfer_guard(&self) -> TransferGuard {
        bump_max(&self.f.transfers, &self.f.max_transfers);
        TransferGuard { f: self.f.clone() }
    }
}

impl Drop for FaultBackend {
    fn drop(&mut self) {
        self.f.open.fetch_sub(1, Ordering::SeqCst);
        self.f.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

fn io(e: std::io::Error, p: &Path) -> Error {
    match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(p.display().to_string()),
        _ => Error::Io(e),
    }
}

#[async_trait]
impl Backend for FaultBackend {
    fn protocol(&self) -> Protocol {
        Protocol::Sftp
    }

    fn caps(&self) -> Caps {
        let mut c = self.inner.caps();
        if self.f.no_resume.load(Ordering::SeqCst) {
            c.resume_download = false;
            c.resume_upload = false;
        }
        c
    }

    async fn home(&mut self) -> Result<String> {
        Ok("/".into())
    }

    async fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let _g = self.op().await;
        self.f.lists.fetch_add(1, Ordering::SeqCst);
        self.inner.list(path).await
    }

    async fn stat(&mut self, path: &str) -> Result<Entry> {
        let _g = self.op().await;
        self.f.stats.fetch_add(1, Ordering::SeqCst);
        self.inner.stat(path).await
    }

    async fn download(
        &mut self,
        path: &str,
        offset: u64,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<u64> {
        let _g = self.op().await;
        let _t = self.transfer_guard();
        let mut limit = self.f.take_fail_after();
        if limit == u64::MAX && Faults::take_counter(&self.f.fail_transfers) {
            return Err(Error::Connection("injected failure before transfer".into()));
        }
        let p = self.inner.resolve(path);
        let mut file = tokio::fs::File::open(&p).await.map_err(|e| io(e, &p))?;
        file.seek(std::io::SeekFrom::Start(offset)).await?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            let delay = self.f.chunk_delay_us.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(Duration::from_micros(delay)).await;
            }
            if (n as u64) > limit {
                let k = limit as usize;
                sink.write_all(&buf[..k]).await?;
                progress(k as u64);
                return Err(Error::Connection("injected connection reset".into()));
            }
            if limit != u64::MAX {
                limit -= n as u64;
            }
            sink.write_all(&buf[..n]).await?;
            total += n as u64;
            progress(n as u64);
        }
        Ok(total)
    }

    async fn upload(
        &mut self,
        path: &str,
        offset: u64,
        _size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<u64> {
        let _g = self.op().await;
        let _t = self.transfer_guard();
        let mut limit = self.f.take_fail_after();
        if limit == u64::MAX && Faults::take_counter(&self.f.fail_transfers) {
            return Err(Error::Connection("injected failure before transfer".into()));
        }
        let p = self.inner.resolve(path);
        let mut f = if offset > 0 {
            let mut f = tokio::fs::OpenOptions::new().write(true).open(&p).await.map_err(|e| io(e, &p))?;
            f.set_len(offset).await?;
            f.seek(std::io::SeekFrom::Start(offset)).await?;
            f
        } else {
            tokio::fs::File::create(&p).await.map_err(|e| io(e, &p))?
        };
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = source.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            let delay = self.f.chunk_delay_us.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(Duration::from_micros(delay)).await;
            }
            if (n as u64) > limit {
                let k = limit as usize;
                f.write_all(&buf[..k]).await?;
                f.flush().await?;
                progress(k as u64);
                return Err(Error::Connection("injected connection reset".into()));
            }
            if limit != u64::MAX {
                limit -= n as u64;
            }
            f.write_all(&buf[..n]).await?;
            total += n as u64;
            progress(n as u64);
        }
        f.flush().await?;
        Ok(total)
    }

    async fn mkdir(&mut self, path: &str) -> Result<()> {
        let _g = self.op().await;
        self.f.mkdirs.fetch_add(1, Ordering::SeqCst);
        self.inner.mkdir(path).await
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let _g = self.op().await;
        self.inner.rename(from, to).await
    }

    async fn remove_file(&mut self, path: &str) -> Result<()> {
        let _g = self.op().await;
        self.inner.remove_file(path).await
    }

    async fn remove_dir(&mut self, path: &str) -> Result<()> {
        let _g = self.op().await;
        self.inner.remove_dir(path).await
    }

    async fn set_mtime(&mut self, path: &str, mtime: i64) -> Result<()> {
        let _g = self.op().await;
        self.f.set_mtimes.fetch_add(1, Ordering::SeqCst);
        self.inner.set_mtime(path, mtime).await
    }

    async fn checksum(&mut self, path: &str) -> Result<Option<Checksum>> {
        let _g = self.op().await;
        if self.f.wrong_checksum.load(Ordering::SeqCst) {
            return Ok(Some(Checksum::new(HashKind::Sha256, "0".repeat(64))));
        }
        self.inner.checksum(path).await
    }

    async fn close(&mut self) -> Result<()> {
        self.f.closed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

pub struct TestConnector {
    pub root: PathBuf,
    pub f: Arc<Faults>,
}

#[async_trait]
impl Connector for TestConnector {
    async fn connect(&self, _site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>> {
        self.f.connects.fetch_add(1, Ordering::SeqCst);
        self.f.sources.lock().unwrap().push(ctx.source.clone());
        if Faults::take_counter(&self.f.fail_connects) {
            return Err(Error::Connection("injected connect failure".into()));
        }
        bump_max(&self.f.open, &self.f.max_open);
        Ok(Box::new(FaultBackend { inner: LocalBackend::new(&self.root), f: self.f.clone() }))
    }
}

pub struct Env {
    pub remote: tempfile::TempDir,
    pub local: tempfile::TempDir,
    pub f: Arc<Faults>,
    pub engine: Engine,
    pub ctx: ConnectCtx,
}

pub fn config() -> EngineConfig {
    EngineConfig {
        parallel: 4,
        retries: 3,
        retry_delay: Duration::from_millis(10),
        verify_checksums: true,
        default_conflict: ConflictAction::Overwrite,
        preserve_mtime: true,
        transfer_log: None,
        download_limit: 0,
        upload_limit: 0,
    }
}

pub fn site() -> Site {
    Site { name: "test site".into(), host: "local.test".into(), user: "tester".into(), ..Default::default() }
}

impl Env {
    pub fn new(cfg: EngineConfig) -> Env {
        let remote = tempfile::tempdir().unwrap();
        let local = tempfile::tempdir().unwrap();
        let f = Faults::new();
        let ctx = ConnectCtx::auto_accept();
        let connector = Arc::new(TestConnector { root: remote.path().to_path_buf(), f: f.clone() });
        let engine = Engine::new(tokio::runtime::Handle::current(), connector, ctx.clone(), cfg);
        Env { remote, local, f, engine, ctx }
    }

    pub fn r(&self, rel: &str) -> PathBuf {
        let mut p = self.remote.path().to_path_buf();
        for c in rel.split('/').filter(|c| !c.is_empty()) {
            p.push(c);
        }
        p
    }

    pub fn l(&self, rel: &str) -> PathBuf {
        let mut p = self.local.path().to_path_buf();
        for c in rel.split('/').filter(|c| !c.is_empty()) {
            p.push(c);
        }
        p
    }

    pub fn up(&self, local_rel: &str, remote: &str) -> TransferRequest {
        TransferRequest {
            site: site(),
            direction: Direction::Upload,
            local: self.l(local_rel),
            remote: remote.to_string(),
            ..Default::default()
        }
    }

    pub fn down(&self, remote: &str, local_rel: &str) -> TransferRequest {
        let meta = std::fs::metadata(self.r(remote)).ok();
        TransferRequest {
            site: site(),
            direction: Direction::Download,
            local: self.l(local_rel),
            remote: remote.to_string(),
            size: meta.as_ref().filter(|m| m.is_file()).map(|m| m.len()),
            modified: meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64),
            ..Default::default()
        }
    }

    pub async fn idle(&self) {
        tokio::time::timeout(Duration::from_secs(120), self.engine.wait_idle())
            .await
            .expect("engine did not become idle");
    }

    pub fn job(&self, id: JobId) -> JobView {
        let s = self.engine.snapshot();
        s.queued
            .iter()
            .chain(s.failed.iter())
            .chain(s.successful.iter())
            .find(|j| j.id == id)
            .cloned()
            .unwrap_or_else(|| panic!("job {id} not in snapshot"))
    }

    pub fn log_text(&self) -> String {
        self.ctx.log.since(0).iter().map(|l| format!("{}\t{}\t{}\n", l.level.label(), l.source, l.text)).collect()
    }
}

pub fn data(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

pub fn write(p: &Path, bytes: &[u8]) {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(p, bytes).unwrap();
}

pub fn set_mtime(p: &Path, secs: i64) {
    let t = std::time::UNIX_EPOCH + Duration::from_secs(secs as u64);
    std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
}

pub fn mtime(p: &Path) -> i64 {
    std::fs::metadata(p).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

pub fn make_tree(root: &Path, files: usize, seed: u64) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for i in 0..files {
        let rel = format!("d{}/e{}/f{}/file{i:05}.bin", i % 7, (i / 7) % 5, (i / 35) % 3);
        let bytes = data(seed + i as u64, (i * 37) % 5000);
        write(&root.join(&rel), &bytes);
        out.push((rel, bytes));
    }
    for e in ["empty1", "d0/empty2", "d1/e1/deep/empty3"] {
        std::fs::create_dir_all(root.join(e)).unwrap();
    }
    out
}

pub fn assert_tree(root: &Path, files: &[(String, Vec<u8>)]) {
    for (rel, bytes) in files {
        let got = std::fs::read(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
        assert!(got == *bytes, "{rel} differs");
    }
    for e in ["empty1", "d0/empty2", "d1/e1/deep/empty3"] {
        assert!(root.join(e).is_dir(), "empty dir {e} missing");
    }
}
