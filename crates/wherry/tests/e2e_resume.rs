use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wherry_app::connect::ProtocolConnector;
use wherry_core::hash::{HashKind, hash_file};
use wherry_core::{AuthKind, AutoPrompter, ConnectCtx, Connector, Protocol, Secret, Site};
use wherry_testkit::proxy::FaultProxy;
use wherry_xfer::{ConflictAction, Direction, Engine, EngineConfig, JobView, TransferRequest};

const MIB: usize = 1024 * 1024;

struct Tree {
    root: PathBuf,
    files: Vec<PathBuf>,
    empty_dirs: Vec<PathBuf>,
    bytes: u64,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn fill(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let v = self.next().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
}

fn make_tree(root: &Path, small: usize, large: usize, large_size: usize, seed: u64) -> Tree {
    let mut rng = Rng(seed | 1);
    let mut files = Vec::new();
    let mut bytes = 0u64;
    std::fs::create_dir_all(root).unwrap();
    for i in 0..large {
        let rel = PathBuf::from(format!("big-{i}.bin"));
        let mut data = vec![0u8; large_size];
        rng.fill(&mut data);
        std::fs::write(root.join(&rel), &data).unwrap();
        bytes += data.len() as u64;
        files.push(rel);
    }
    for i in 0..small {
        let dir =
            PathBuf::from(format!("d{}", i % 6)).join(format!("e{}", (i / 6) % 5)).join(format!("f{}", (i / 30) % 4));
        std::fs::create_dir_all(root.join(&dir)).unwrap();
        let rel = dir.join(format!("file {i} ü.dat"));
        let len = (rng.next() % 48_000) as usize + (i % 3) * 7;
        let mut data = vec![0u8; len];
        rng.fill(&mut data);
        std::fs::write(root.join(&rel), &data).unwrap();
        bytes += len as u64;
        files.push(rel);
    }
    let mut empty_dirs = Vec::new();
    for name in ["empty-a", "d1/empty-b", "d2/e3/empty-c"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        empty_dirs.push(PathBuf::from(name));
    }
    Tree { root: root.to_path_buf(), files, empty_dirs, bytes }
}

async fn assert_same_tree(tree: &Tree, other: &Path) {
    for rel in &tree.files {
        let a = hash_file(&tree.root.join(rel), HashKind::Sha256).await.unwrap();
        let b = hash_file(&other.join(rel), HashKind::Sha256)
            .await
            .unwrap_or_else(|e| panic!("{} missing on the other side: {e}", rel.display()));
        assert_eq!(a, b, "{} differs", rel.display());
    }
    for rel in &tree.empty_dirs {
        assert!(other.join(rel).is_dir(), "empty directory {} missing", rel.display());
    }
}

fn engine(ctx: ConnectCtx) -> Engine {
    let config = EngineConfig {
        parallel: 4,
        retries: 10,
        retry_delay: Duration::from_millis(200),
        verify_checksums: true,
        default_conflict: ConflictAction::Overwrite,
        preserve_mtime: true,
        transfer_log: None,
        download_limit: 0,
        upload_limit: 0,
    };
    let e = Engine::new(tokio::runtime::Handle::current(), Arc::new(ProtocolConnector), ctx, config);
    e.set_snapshot_limit(usize::MAX);
    e
}

struct Outcome {
    cuts: usize,
    file_jobs: usize,
    resumed: usize,
    retried: usize,
    seconds: f64,
    events: Vec<String>,
}

async fn run_with_cuts(
    engine: &Engine,
    req: TransferRequest,
    expected_bytes: u64,
    progress: impl Fn() -> u64,
    hold: Option<&FaultProxy>,
    mut cut: impl FnMut(),
) -> Outcome {
    let start_bytes = progress();
    let mark = |m: f64| start_bytes + (expected_bytes as f64 * m) as u64;
    let mut marks = vec![0.3, 0.6];
    if let Some(p) = hold {
        p.hold_at(mark(marks[0]));
    }
    let mut cuts = 0;
    let started = Instant::now();
    engine.enqueue(req);
    while !engine.is_idle() {
        let due = match hold {
            Some(p) => p.held(),
            None => marks.first().is_some_and(|&m| progress() >= mark(m)),
        };
        if due {
            cut();
            cuts += 1;
            marks.remove(0);
            if let Some(p) = hold {
                match marks.first() {
                    Some(&m) => p.hold_at(mark(m)),
                    None => p.release(),
                }
            }
        }
        if started.elapsed() > Duration::from_secs(600) {
            if let Some(p) = hold {
                p.release();
            }
            let log: Vec<String> = engine.log().since(0).iter().rev().take(40).map(|l| l.text.clone()).collect();
            panic!("transfer did not finish in 600 s; last log lines: {log:#?}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    if let Some(p) = hold {
        p.release();
    }
    let seconds = started.elapsed().as_secs_f64();
    let snap = engine.snapshot();
    if snap.failed_count > 0 {
        let errs: Vec<String> = snap.failed.iter().take(10).map(|j| format!("{}: {:?}", j.remote, j.error)).collect();
        panic!("{} jobs failed: {errs:#?}", snap.failed_count);
    }
    let files: Vec<&JobView> = snap.successful.iter().filter(|j| !j.is_dir).collect();
    let events: Vec<String> = engine
        .log()
        .since(0)
        .iter()
        .map(|l| l.text.clone())
        .filter(|t| ["Retrying", "Idle connection", "Resuming", "reconnect"].iter().any(|k| t.contains(k)))
        .collect();
    let outcome = Outcome {
        cuts,
        file_jobs: files.len(),
        resumed: files.iter().filter(|j| j.resumed_from > 0).count(),
        retried: files.iter().filter(|j| j.attempts > 1).count(),
        seconds,
        events,
    };
    engine.clear_successful();
    outcome
}

fn report(name: &str, tree: &Tree, o: &Outcome) {
    eprintln!(
        "{name}: {} files, {:.1} MiB, {} cuts, {} retried, {} resumed, {:.2} s",
        o.file_jobs,
        tree.bytes as f64 / MIB as f64,
        o.cuts,
        o.retried,
        o.resumed,
        o.seconds
    );
}

fn dir_bytes(path: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for item in rd.flatten() {
            match std::fs::metadata(item.path()) {
                Ok(m) if m.is_dir() => stack.push(item.path()),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
        }
    }
    total
}

fn descendants(root: u32) -> Vec<u32> {
    let out = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output().expect("ps");
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut it = line.split_whitespace();
        if let (Some(p), Some(pp)) = (it.next(), it.next())
            && let (Ok(p), Ok(pp)) = (p.parse::<u32>(), pp.parse::<u32>())
        {
            children.entry(pp).or_default().push(p);
        }
    }
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(p) = stack.pop() {
        for c in children.get(&p).cloned().unwrap_or_default() {
            found.push(c);
            stack.push(c);
        }
    }
    found
}

fn kill_pids(pids: &[u32]) -> usize {
    let mut killed = 0;
    for pid in pids {
        if Command::new("kill").arg("-9").arg(pid.to_string()).status().map(|s| s.success()).unwrap_or(false) {
            killed += 1;
        }
    }
    killed
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[cfg_attr(
    windows,
    ignore = "needs the OpenSSH sshd and ps and kill to cut its session processes, which Windows lacks"
)]
async fn sftp_big_tree_survives_killed_sessions() {
    let sshd = wherry_testkit::sshd::Sshd::start();
    let proxy = FaultProxy::start(std::net::SocketAddr::from(([127, 0, 0, 1], sshd.port))).await;
    let work = tempfile::tempdir().unwrap();
    let tree = make_tree(&work.path().join("tree"), 1200, 3, 40 * MIB, 7);
    let site = Site {
        protocol: Protocol::Sftp,
        host: "127.0.0.1".into(),
        port: proxy.port,
        user: sshd.user.clone(),
        auth: AuthKind::KeyFile,
        key_file: Some(sshd.client_key.private.clone()),
        ..Site::default()
    };
    let ctx = ConnectCtx::for_tests(Arc::new(AutoPrompter::accept_all()), None);
    let e = engine(ctx);
    let master = sshd.server.pid();
    let remote_root = sshd.data.join("up");
    let up = run_with_cuts(
        &e,
        TransferRequest {
            site: site.clone(),
            direction: Direction::Upload,
            local: tree.root.clone(),
            remote: remote_root.display().to_string(),
            is_dir: true,
            ..TransferRequest::default()
        },
        tree.bytes,
        || proxy.bytes(),
        Some(&proxy),
        || {
            let killed = kill_pids(&descendants(master));
            eprintln!("killed {killed} sshd session processes");
        },
    )
    .await;
    report("sftp upload", &tree, &up);
    assert_eq!(up.cuts, 2);
    assert_eq!(up.file_jobs, tree.files.len());
    assert!(up.retried + up.resumed > 0, "no job was retried or resumed: {:#?}", up.events);
    assert!(up.resumed > 0, "no upload resumed: {:#?}", up.events);
    assert_same_tree(&tree, &remote_root).await;

    let down_dir = work.path().join("down");
    let down = run_with_cuts(
        &e,
        TransferRequest {
            site,
            direction: Direction::Download,
            local: down_dir.clone(),
            remote: remote_root.display().to_string(),
            is_dir: true,
            ..TransferRequest::default()
        },
        tree.bytes,
        || proxy.bytes(),
        Some(&proxy),
        || {
            let killed = kill_pids(&descendants(master));
            eprintln!("killed {killed} sshd session processes");
        },
    )
    .await;
    report("sftp download", &tree, &down);
    assert_eq!(down.cuts, 2);
    assert!(down.resumed > 0, "no download resumed: {:#?}", down.events);
    assert_same_tree(&tree, &down_dir).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s3_big_tree_survives_network_outages() {
    let minio = wherry_testkit::minio::shared();
    let proxy = FaultProxy::start(minio.addr()).await;
    let work = tempfile::tempdir().unwrap();
    let tree = make_tree(&work.path().join("tree"), 600, 3, 40 * MIB, 11);
    let site = Site {
        protocol: Protocol::S3,
        host: format!("http://127.0.0.1:{}", proxy.port),
        user: minio.access_key.clone(),
        secret: Some(Secret::new(minio.secret_key.clone())),
        s3_region: minio.region.clone(),
        ..Site::default()
    };
    let ctx = ConnectCtx::for_tests(Arc::new(AutoPrompter::accept_all()), None);
    let mut b = ProtocolConnector.connect(&site, &ctx).await.expect("connect");
    let bucket = format!("e2e-{}", std::process::id());
    b.mkdir(&format!("/{bucket}")).await.unwrap();
    let e = engine(ctx);
    let remote_root = format!("/{bucket}/tree");
    let up = run_with_cuts(
        &e,
        TransferRequest {
            site: site.clone(),
            direction: Direction::Upload,
            local: tree.root.clone(),
            remote: remote_root.clone(),
            is_dir: true,
            ..TransferRequest::default()
        },
        tree.bytes,
        || proxy.bytes(),
        Some(&proxy),
        || proxy.outage(Duration::from_millis(2500)),
    )
    .await;
    report("s3 upload", &tree, &up);
    assert_eq!(up.cuts, 2);
    assert_eq!(up.file_jobs, tree.files.len());
    assert!(up.retried + up.resumed > 0, "no job was retried or resumed: {:#?}", up.events);
    assert!(up.resumed > 0, "no multipart upload resumed");

    let down_dir = work.path().join("down");
    let down = run_with_cuts(
        &e,
        TransferRequest {
            site,
            direction: Direction::Download,
            local: down_dir.clone(),
            remote: remote_root,
            is_dir: true,
            ..TransferRequest::default()
        },
        tree.bytes,
        || proxy.bytes(),
        Some(&proxy),
        || proxy.outage(Duration::from_millis(2500)),
    )
    .await;
    report("s3 download", &tree, &down);
    assert_eq!(down.cuts, 2);
    assert!(down.resumed > 0, "no download resumed: {:#?}", down.events);
    assert_same_tree(&tree, &down_dir).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn webdav_big_tree_survives_cut_connections() {
    let dav = wherry_testkit::webdav::rclone(wherry_testkit::webdav::RcloneOpts::default());
    let proxy = FaultProxy::start(std::net::SocketAddr::from(([127, 0, 0, 1], dav.port()))).await;
    let work = tempfile::tempdir().unwrap();
    let tree = make_tree(&work.path().join("tree"), 600, 3, 40 * MIB, 13);
    let site = Site {
        protocol: Protocol::WebDav,
        host: format!("http://127.0.0.1:{}/", proxy.port),
        user: dav.user.clone(),
        secret: Some(Secret::new(dav.password.clone())),
        ..Site::default()
    };
    let ctx = ConnectCtx::for_tests(Arc::new(AutoPrompter::accept_all()), None);
    let e = engine(ctx);
    let up = run_with_cuts(
        &e,
        TransferRequest {
            site: site.clone(),
            direction: Direction::Upload,
            local: tree.root.clone(),
            remote: "/up".into(),
            is_dir: true,
            ..TransferRequest::default()
        },
        tree.bytes,
        || proxy.bytes(),
        Some(&proxy),
        || proxy.cut_all(),
    )
    .await;
    report("webdav upload", &tree, &up);
    assert_eq!(up.cuts, 2);
    assert_eq!(up.file_jobs, tree.files.len());
    assert!(up.retried + up.resumed > 0, "no job was retried or resumed: {:#?}", up.events);
    assert_same_tree(&tree, &dav.root.join("up")).await;

    let down_dir = work.path().join("down");
    let down = run_with_cuts(
        &e,
        TransferRequest {
            site,
            direction: Direction::Download,
            local: down_dir.clone(),
            remote: "/up".into(),
            is_dir: true,
            ..TransferRequest::default()
        },
        tree.bytes,
        || proxy.bytes(),
        Some(&proxy),
        || proxy.cut_all(),
    )
    .await;
    report("webdav download", &tree, &down);
    assert_eq!(down.cuts, 2);
    assert!(down.resumed > 0, "no download resumed: {:#?}", down.events);
    assert_same_tree(&tree, &down_dir).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ftps_big_tree_survives_cut_control_connections() {
    let ftpd = wherry_testkit::ftpd::Ftpd::explicit();
    let proxy = FaultProxy::start(std::net::SocketAddr::from(([127, 0, 0, 1], ftpd.port()))).await;
    let work = tempfile::tempdir().unwrap();
    let tree = make_tree(&work.path().join("tree"), 400, 3, 40 * MIB, 17);
    let mut site = ftpd.site(wherry_core::FtpMode::Passive);
    site.port = proxy.port;
    let ctx = ConnectCtx::for_tests(Arc::new(AutoPrompter::accept_all()), None);
    let e = engine(ctx);
    let up = run_with_cuts(
        &e,
        TransferRequest {
            site: site.clone(),
            direction: Direction::Upload,
            local: tree.root.clone(),
            remote: "/up".into(),
            is_dir: true,
            ..TransferRequest::default()
        },
        tree.bytes,
        || dir_bytes(&ftpd.root().join("up")),
        None,
        || proxy.outage(Duration::from_millis(1500)),
    )
    .await;
    report("ftps upload", &tree, &up);
    assert_eq!(up.cuts, 2);
    assert_eq!(up.file_jobs, tree.files.len());
    assert!(up.retried + up.resumed > 0, "no job was retried or resumed: {:#?}", up.events);
    assert!(up.resumed > 0, "no upload resumed: {:#?}", up.events);
    assert_same_tree(&tree, &ftpd.root().join("up")).await;

    let down_dir = work.path().join("down");
    let down = run_with_cuts(
        &e,
        TransferRequest {
            site,
            direction: Direction::Download,
            local: down_dir.clone(),
            remote: "/up".into(),
            is_dir: true,
            ..TransferRequest::default()
        },
        tree.bytes,
        || dir_bytes(&down_dir),
        None,
        || proxy.outage(Duration::from_millis(1500)),
    )
    .await;
    report("ftps download", &tree, &down);
    assert_eq!(down.cuts, 2);
    assert!(down.resumed > 0, "no download resumed: {:#?}", down.events);
    assert_same_tree(&tree, &down_dir).await;
}
