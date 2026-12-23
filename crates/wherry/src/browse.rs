use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};
use wherry_core::{Backend, Caps, ConnectCtx, Connector, Entry, Error, Site, path as rpath, remove_recursive};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowseOp {
    List(String),
    Mkdir(String),
    Rename { from: String, to: String },
    Delete(Vec<(String, bool)>),
    Chmod { paths: Vec<String>, mode: u32 },
}

impl BrowseOp {
    pub fn describe(&self) -> String {
        match self {
            BrowseOp::List(p) => format!("Listing {p}"),
            BrowseOp::Mkdir(p) => format!("Creating directory {p}"),
            BrowseOp::Rename { from, to } => format!("Renaming {from} to {to}"),
            BrowseOp::Delete(items) => format!("Deleting {} item(s)", items.len()),
            BrowseOp::Chmod { paths, mode } => format!("Setting permissions {:03o} on {} item(s)", mode, paths.len()),
        }
    }

    pub fn affected_dirs(&self) -> Vec<String> {
        let parent = |p: &str| rpath::parent(p).unwrap_or_else(|| "/".to_string());
        let mut dirs: Vec<String> = match self {
            BrowseOp::List(_) => Vec::new(),
            BrowseOp::Mkdir(p) => vec![parent(p)],
            BrowseOp::Rename { from, to } => vec![parent(from), parent(to)],
            BrowseOp::Delete(items) => items.iter().map(|(p, _)| parent(p)).collect(),
            BrowseOp::Chmod { paths, .. } => paths.iter().map(|p| parent(p)).collect(),
        };
        dirs.sort();
        dirs.dedup();
        dirs
    }
}

#[derive(Clone, Debug)]
pub enum OpOutput {
    Listed(Vec<Entry>),
    Done,
}

#[derive(Clone, Debug)]
pub struct OpError {
    pub message: String,
    pub cancelled: bool,
}

#[derive(Clone, Debug)]
pub enum BrowseEvent {
    Connected { session: u64, home: String, caps: Caps },
    ConnectFailed { session: u64, message: String, auth: bool, cancelled: bool },
    Lost { session: u64, message: String },
    Reconnected { session: u64, caps: Caps },
    Done { session: u64, op: BrowseOp, result: Result<OpOutput, OpError> },
    Disconnected { session: u64 },
}

pub type EventSink = Arc<dyn Fn(BrowseEvent) + Send + Sync>;

enum Ctrl {
    Connect { session: u64, site: Box<Site> },
    Disconnect { session: u64 },
    Op { session: u64, epoch: u64, op: BrowseOp },
}

#[derive(Clone)]
pub struct Cancel {
    flag: Arc<watch::Sender<bool>>,
}

impl Cancel {
    pub fn new() -> Self {
        Cancel { flag: Arc::new(watch::channel(false).0) }
    }

    pub fn cancel(&self) {
        self.flag.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.flag.borrow()
    }

    pub async fn cancelled(&self) {
        let mut rx = self.flag.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }
}

impl Default for Cancel {
    fn default() -> Self {
        Cancel::new()
    }
}

pub struct Browser {
    tx: mpsc::UnboundedSender<Ctrl>,
    current: Arc<Mutex<Cancel>>,
    epoch: Arc<AtomicU64>,
}

impl Browser {
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        connector: Arc<dyn Connector>,
        ctx: ConnectCtx,
        sink: EventSink,
    ) -> Browser {
        let (tx, rx) = mpsc::unbounded_channel();
        let current = Arc::new(Mutex::new(Cancel::new()));
        let epoch = Arc::new(AtomicU64::new(0));
        let worker = Worker {
            connector,
            ctx,
            sink,
            current: current.clone(),
            epoch: epoch.clone(),
            backend: None,
            site: None,
            session: 0,
        };
        rt.spawn(worker.run(rx));
        Browser { tx, current, epoch }
    }

    pub fn connect(&self, session: u64, site: Site) {
        self.cancel();
        let _ = self.tx.send(Ctrl::Connect { session, site: Box::new(site) });
    }

    pub fn disconnect(&self, session: u64) {
        self.cancel();
        let _ = self.tx.send(Ctrl::Disconnect { session });
    }

    pub fn op(&self, session: u64, op: BrowseOp) {
        let epoch = self.epoch.load(Ordering::SeqCst);
        let _ = self.tx.send(Ctrl::Op { session, epoch, op });
    }

    pub fn cancel(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.current.lock().unwrap().cancel();
    }
}

struct Worker {
    connector: Arc<dyn Connector>,
    ctx: ConnectCtx,
    sink: EventSink,
    current: Arc<Mutex<Cancel>>,
    epoch: Arc<AtomicU64>,
    backend: Option<Box<dyn Backend>>,
    site: Option<Site>,
    session: u64,
}

impl Worker {
    fn fresh_token(&self) -> Cancel {
        let t = Cancel::new();
        *self.current.lock().unwrap() = t.clone();
        t
    }

    fn src(&self) -> &str {
        &self.ctx.source
    }

    async fn close_backend(&mut self) {
        if let Some(mut b) = self.backend.take() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(3), b.close()).await;
        }
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Ctrl>) {
        while let Some(c) = rx.recv().await {
            match c {
                Ctrl::Connect { session, site } => self.handle_connect(session, *site).await,
                Ctrl::Disconnect { session } => {
                    let had = self.backend.is_some();
                    self.close_backend().await;
                    if had || self.site.is_some() {
                        self.ctx.log.status(self.src(), "Disconnected from server");
                    }
                    self.site = None;
                    self.session = session;
                    (self.sink)(BrowseEvent::Disconnected { session });
                }
                Ctrl::Op { session, epoch, op } => self.handle_op(session, epoch, op).await,
            }
        }
        self.close_backend().await;
    }

    async fn handle_connect(&mut self, session: u64, site: Site) {
        if self.backend.is_some() {
            self.close_backend().await;
            self.ctx.log.status(self.src(), "Disconnected from previous server");
        }
        self.session = session;
        self.site = None;
        let token = self.fresh_token();
        self.ctx.log.status(self.src(), format!("Connecting to {} ...", site.display_name()));
        match open(&self.connector, &self.ctx, &site, &token).await {
            Ok((b, home)) => {
                let caps = b.caps();
                self.ctx.log.status(self.src(), format!("Connected, home directory {home}"));
                self.backend = Some(b);
                self.site = Some(site);
                (self.sink)(BrowseEvent::Connected { session, home, caps });
            }
            Err(e) => {
                let cancelled = matches!(e, Error::Cancelled);
                let auth = matches!(e, Error::Auth(_));
                let message = if cancelled { "Connection attempt cancelled".to_string() } else { e.plain() };
                self.ctx.log.error(self.src(), connect_failure_line(&message));
                (self.sink)(BrowseEvent::ConnectFailed { session, message, auth, cancelled });
            }
        }
    }

    async fn handle_op(&mut self, session: u64, epoch: u64, op: BrowseOp) {
        if session != self.session || self.site.is_none() {
            let err = OpError { message: "Not connected".into(), cancelled: false };
            (self.sink)(BrowseEvent::Done { session, op, result: Err(err) });
            return;
        }
        if epoch < self.epoch.load(Ordering::SeqCst) {
            let err = OpError { message: "Cancelled".into(), cancelled: true };
            (self.sink)(BrowseEvent::Done { session, op, result: Err(err) });
            return;
        }
        let token = self.fresh_token();
        if self.backend.is_none() {
            let site = self.site.clone().unwrap_or_default();
            self.ctx.log.status(self.src(), format!("Reconnecting to {} ...", site.display_name()));
            match open(&self.connector, &self.ctx, &site, &token).await {
                Ok((b, _)) => {
                    let caps = b.caps();
                    self.backend = Some(b);
                    self.ctx.log.status(self.src(), "Reconnected");
                    (self.sink)(BrowseEvent::Reconnected { session, caps });
                }
                Err(e) => {
                    let cancelled = matches!(e, Error::Cancelled);
                    let message = if cancelled { "Cancelled".to_string() } else { e.plain() };
                    self.ctx.log.error(self.src(), format!("Could not reconnect: {message}"));
                    (self.sink)(BrowseEvent::Lost { session, message: message.clone() });
                    (self.sink)(BrowseEvent::Done { session, op, result: Err(OpError { message, cancelled }) });
                    return;
                }
            }
        }
        let backend = self.backend.as_mut().expect("backend present");
        let log = self.ctx.log.clone();
        let src = self.ctx.source.clone();
        let result = tokio::select! {
            r = execute(backend.as_mut(), &op, &log, &src) => r,
            _ = token.cancelled() => Err(Error::Cancelled),
        };
        let result = match result {
            Ok(out) => Ok(out),
            Err(e) => {
                let cancelled = matches!(e, Error::Cancelled);
                if e.needs_new_connection() {
                    self.backend = None;
                    if cancelled {
                        self.ctx.log.error(&src, "Operation cancelled by user");
                    } else {
                        self.ctx.log.error(&src, format!("Connection lost: {}", e.plain()));
                        (self.sink)(BrowseEvent::Lost { session, message: e.plain() });
                    }
                } else {
                    self.ctx.log.error(&src, format!("{} failed: {}", op.describe(), e.plain()));
                }
                Err(OpError { message: if cancelled { "Cancelled".to_string() } else { e.plain() }, cancelled })
            }
        };
        (self.sink)(BrowseEvent::Done { session, op, result });
    }
}

pub fn connect_failure_line(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    if lower.starts_with("could not connect") {
        let mut c = message.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => String::new(),
        }
    } else {
        format!("Could not connect: {message}")
    }
}

async fn open(
    connector: &Arc<dyn Connector>,
    ctx: &ConnectCtx,
    site: &Site,
    token: &Cancel,
) -> Result<(Box<dyn Backend>, String), Error> {
    let fut = async {
        let mut b = connector.connect(site, ctx).await?;
        let home = b.home().await?;
        Ok((b, home))
    };
    tokio::select! {
        r = fut => r,
        _ = token.cancelled() => Err(Error::Cancelled),
    }
}

async fn execute(b: &mut dyn Backend, op: &BrowseOp, log: &wherry_core::Log, src: &str) -> Result<OpOutput, Error> {
    match op {
        BrowseOp::List(p) => {
            log.status(src, format!("Retrieving directory listing of \"{p}\"..."));
            let entries = b.list(p).await?;
            log.status(src, format!("Directory listing of \"{p}\" successful ({} entries)", entries.len()));
            Ok(OpOutput::Listed(entries))
        }
        BrowseOp::Mkdir(p) => {
            log.command(src, format!("MKDIR {p}"));
            b.mkdir(p).await?;
            log.status(src, format!("Created directory {p}"));
            Ok(OpOutput::Done)
        }
        BrowseOp::Rename { from, to } => {
            log.command(src, format!("RENAME {from} -> {to}"));
            b.rename(from, to).await?;
            log.status(src, format!("Renamed {from} to {to}"));
            Ok(OpOutput::Done)
        }
        BrowseOp::Delete(items) => {
            for (p, is_dir) in items {
                if *is_dir {
                    log.command(src, format!("DELETE (recursive) {p}"));
                    let n = remove_recursive(b, p).await?;
                    log.status(src, format!("Deleted {p} ({n} entries)"));
                } else {
                    log.command(src, format!("DELETE {p}"));
                    b.remove_file(p).await?;
                    log.status(src, format!("Deleted {p}"));
                }
            }
            Ok(OpOutput::Done)
        }
        BrowseOp::Chmod { paths, mode } => {
            for p in paths {
                log.command(src, format!("CHMOD {mode:03o} {p}"));
                b.chmod(p, *mode).await?;
            }
            log.status(src, format!("Permissions set to {mode:03o}"));
            Ok(OpOutput::Done)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc as smpsc;
    use std::time::Duration;

    use async_trait::async_trait;
    use tokio::io::{AsyncRead, AsyncWrite};
    use wherry_core::local::LocalBackend;
    use wherry_core::{Checksum, ProgressFn, Protocol, Result};

    #[test]
    fn connect_failures_read_as_one_plain_line() {
        let e = Error::Connection("could not connect to 127.0.0.1:42999: Connection refused (os error 111)".into());
        assert_eq!(
            connect_failure_line(&e.plain()),
            "Could not connect to 127.0.0.1:42999: the server refused the connection"
        );
        assert_eq!(
            connect_failure_line("authentication failed: wrong password"),
            "Could not connect: authentication failed: wrong password"
        );
        let text = crate::app::connect_failure_text(&e.plain());
        assert!(text.ends_with("Check the host name and port, and that the server is running."), "{text}");
        assert!(!text.contains("os error"));
    }

    #[test]
    fn cancel_token_wakes_waiters() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let token = Cancel::new();
        assert!(!token.is_cancelled());
        let waiter = token.clone();
        rt.block_on(async move {
            let h = tokio::spawn(async move { waiter.cancelled().await });
            tokio::time::sleep(Duration::from_millis(20)).await;
            token.cancel();
            tokio::time::timeout(Duration::from_secs(2), h).await.unwrap().unwrap();
            assert!(token.is_cancelled());
            tokio::time::timeout(Duration::from_millis(50), token.cancelled()).await.unwrap();
        });
    }

    struct Flaky {
        inner: LocalBackend,
        fail_next_list: Arc<AtomicUsize>,
        slow: bool,
    }

    #[async_trait]
    impl Backend for Flaky {
        fn protocol(&self) -> Protocol {
            Protocol::Sftp
        }
        fn caps(&self) -> Caps {
            self.inner.caps()
        }
        async fn home(&mut self) -> Result<String> {
            Ok("/".into())
        }
        async fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
            if self.slow {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            if self.fail_next_list.load(Ordering::SeqCst) > 0 {
                self.fail_next_list.fetch_sub(1, Ordering::SeqCst);
                return Err(Error::Connection("socket closed".into()));
            }
            self.inner.list(path).await
        }
        async fn stat(&mut self, path: &str) -> Result<Entry> {
            self.inner.stat(path).await
        }
        async fn download(
            &mut self,
            p: &str,
            o: u64,
            s: &mut (dyn AsyncWrite + Send + Unpin),
            pr: ProgressFn<'_>,
        ) -> Result<u64> {
            self.inner.download(p, o, s, pr).await
        }
        async fn upload(
            &mut self,
            p: &str,
            o: u64,
            n: u64,
            s: &mut (dyn AsyncRead + Send + Unpin),
            pr: ProgressFn<'_>,
        ) -> Result<u64> {
            self.inner.upload(p, o, n, s, pr).await
        }
        async fn mkdir(&mut self, p: &str) -> Result<()> {
            self.inner.mkdir(p).await
        }
        async fn rename(&mut self, a: &str, b: &str) -> Result<()> {
            self.inner.rename(a, b).await
        }
        async fn remove_file(&mut self, p: &str) -> Result<()> {
            self.inner.remove_file(p).await
        }
        async fn remove_dir(&mut self, p: &str) -> Result<()> {
            self.inner.remove_dir(p).await
        }
        async fn chmod(&mut self, p: &str, m: u32) -> Result<()> {
            self.inner.chmod(p, m).await
        }
        async fn checksum(&mut self, p: &str) -> Result<Option<Checksum>> {
            self.inner.checksum(p).await
        }
    }

    struct FlakyConnector {
        root: std::path::PathBuf,
        connects: Arc<AtomicUsize>,
        fail_next_list: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Connector for FlakyConnector {
        async fn connect(&self, site: &Site, _ctx: &ConnectCtx) -> Result<Box<dyn Backend>> {
            self.connects.fetch_add(1, Ordering::SeqCst);
            if site.host == "down.test" {
                return Err(Error::Auth("bad password".into()));
            }
            Ok(Box::new(Flaky {
                inner: LocalBackend::new(&self.root),
                fail_next_list: self.fail_next_list.clone(),
                slow: site.host == "slow.test",
            }))
        }
    }

    struct Rig {
        rt: tokio::runtime::Runtime,
        browser: Browser,
        rx: smpsc::Receiver<BrowseEvent>,
        connects: Arc<AtomicUsize>,
        fail: Arc<AtomicUsize>,
        dir: tempfile::TempDir,
    }

    fn rig() -> Rig {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs/a.txt"), b"hello").unwrap();
        std::fs::write(dir.path().join("top.bin"), b"xyz").unwrap();
        let connects = Arc::new(AtomicUsize::new(0));
        let fail = Arc::new(AtomicUsize::new(0));
        let connector = Arc::new(FlakyConnector {
            root: dir.path().to_path_buf(),
            connects: connects.clone(),
            fail_next_list: fail.clone(),
        });
        let (tx, rx) = smpsc::channel();
        let tx = Mutex::new(tx);
        let browser = Browser::spawn(
            rt.handle(),
            connector,
            ConnectCtx::auto_accept(),
            Arc::new(move |e| {
                let _ = tx.lock().unwrap().send(e);
            }),
        );
        Rig { rt, browser, rx, connects, fail, dir }
    }

    fn next(rx: &smpsc::Receiver<BrowseEvent>) -> BrowseEvent {
        rx.recv_timeout(Duration::from_secs(10)).expect("browse event")
    }

    fn site(host: &str) -> Site {
        Site::from_url(&format!("sftp://u@{host}")).unwrap()
    }

    #[test]
    fn connect_list_and_operations() {
        let r = rig();
        r.browser.connect(1, site("ok.test"));
        assert!(matches!(next(&r.rx), BrowseEvent::Connected { session: 1, ref home, .. } if home == "/"));
        r.browser.op(1, BrowseOp::List("/".into()));
        match next(&r.rx) {
            BrowseEvent::Done { op: BrowseOp::List(p), result: Ok(OpOutput::Listed(entries)), .. } => {
                assert_eq!(p, "/");
                let mut names: Vec<_> = entries.iter().map(|e| e.name.clone()).collect();
                names.sort();
                assert_eq!(names, ["docs", "top.bin"]);
            }
            other => panic!("unexpected {other:?}"),
        }
        r.browser.op(1, BrowseOp::Mkdir("/new".into()));
        assert!(matches!(next(&r.rx), BrowseEvent::Done { result: Ok(OpOutput::Done), .. }));
        assert!(r.dir.path().join("new").is_dir());
        r.browser.op(1, BrowseOp::Rename { from: "/top.bin".into(), to: "/new/moved.bin".into() });
        assert!(matches!(next(&r.rx), BrowseEvent::Done { result: Ok(_), .. }));
        assert!(r.dir.path().join("new/moved.bin").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            r.browser.op(1, BrowseOp::Chmod { paths: vec!["/new/moved.bin".into()], mode: 0o600 });
            assert!(matches!(next(&r.rx), BrowseEvent::Done { result: Ok(_), .. }));
            let m = std::fs::metadata(r.dir.path().join("new/moved.bin")).unwrap().permissions().mode();
            assert_eq!(m & 0o777, 0o600);
        }
        r.browser.op(1, BrowseOp::Delete(vec![("/docs".into(), true), ("/new/moved.bin".into(), false)]));
        assert!(matches!(next(&r.rx), BrowseEvent::Done { result: Ok(_), .. }));
        assert!(!r.dir.path().join("docs").exists());
        assert!(!r.dir.path().join("new/moved.bin").exists());
        r.browser.op(1, BrowseOp::Mkdir("/new".into()));
        assert!(matches!(next(&r.rx), BrowseEvent::Done { result: Err(OpError { cancelled: false, .. }), .. }));
        r.browser.op(7, BrowseOp::List("/".into()));
        assert!(matches!(next(&r.rx), BrowseEvent::Done { session: 7, result: Err(_), .. }));
        r.browser.disconnect(2);
        assert!(matches!(next(&r.rx), BrowseEvent::Disconnected { session: 2 }));
        r.browser.op(2, BrowseOp::List("/".into()));
        assert!(matches!(next(&r.rx), BrowseEvent::Done { result: Err(_), .. }));
        drop(r.browser);
        r.rt.shutdown_timeout(Duration::from_secs(2));
    }

    #[test]
    fn reconnects_on_next_action_after_drop() {
        let r = rig();
        r.browser.connect(1, site("ok.test"));
        assert!(matches!(next(&r.rx), BrowseEvent::Connected { .. }));
        assert_eq!(r.connects.load(Ordering::SeqCst), 1);
        r.fail.store(1, Ordering::SeqCst);
        r.browser.op(1, BrowseOp::List("/".into()));
        assert!(matches!(next(&r.rx), BrowseEvent::Lost { session: 1, .. }));
        assert!(matches!(next(&r.rx), BrowseEvent::Done { result: Err(OpError { cancelled: false, .. }), .. }));
        assert_eq!(r.connects.load(Ordering::SeqCst), 1);
        r.browser.op(1, BrowseOp::List("/".into()));
        assert!(matches!(next(&r.rx), BrowseEvent::Reconnected { session: 1, .. }));
        assert!(matches!(next(&r.rx), BrowseEvent::Done { result: Ok(OpOutput::Listed(_)), .. }));
        assert_eq!(r.connects.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn connect_failure_and_switching_sites() {
        let r = rig();
        r.browser.connect(1, site("down.test"));
        assert!(matches!(next(&r.rx), BrowseEvent::ConnectFailed { session: 1, auth: true, cancelled: false, .. }));
        r.browser.op(1, BrowseOp::List("/".into()));
        assert!(matches!(next(&r.rx), BrowseEvent::Done { result: Err(_), .. }));
        r.browser.connect(2, site("ok.test"));
        assert!(matches!(next(&r.rx), BrowseEvent::Connected { session: 2, .. }));
        r.browser.connect(3, site("ok.test"));
        assert!(matches!(next(&r.rx), BrowseEvent::Connected { session: 3, .. }));
        r.browser.op(2, BrowseOp::List("/".into()));
        assert!(matches!(next(&r.rx), BrowseEvent::Done { session: 2, result: Err(_), .. }));
    }

    #[test]
    fn cancel_current_operation() {
        let r = rig();
        r.browser.connect(1, site("slow.test"));
        assert!(matches!(next(&r.rx), BrowseEvent::Connected { .. }));
        r.browser.op(1, BrowseOp::List("/".into()));
        r.browser.op(1, BrowseOp::List("/docs".into()));
        std::thread::sleep(Duration::from_millis(200));
        r.browser.cancel();
        match next(&r.rx) {
            BrowseEvent::Done { op: BrowseOp::List(p), result: Err(OpError { cancelled: true, .. }), .. } => {
                assert_eq!(p, "/")
            }
            other => panic!("unexpected {other:?}"),
        }
        match next(&r.rx) {
            BrowseEvent::Done { op: BrowseOp::List(p), result: Err(OpError { cancelled: true, .. }), .. } => {
                assert_eq!(p, "/docs")
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn affected_dirs() {
        let op = BrowseOp::Delete(vec![("/a/b".into(), false), ("/a/c".into(), true), ("/x".into(), false)]);
        assert_eq!(op.affected_dirs(), vec!["/".to_string(), "/a".to_string()]);
        let op = BrowseOp::Rename { from: "/a/b".into(), to: "/c/d".into() };
        assert_eq!(op.affected_dirs(), vec!["/a".to_string(), "/c".to_string()]);
        assert!(BrowseOp::List("/".into()).affected_dirs().is_empty());
    }
}
