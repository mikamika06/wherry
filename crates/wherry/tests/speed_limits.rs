use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wherry_app::connect::ProtocolConnector;
use wherry_core::{AuthKind, AutoPrompter, ConnectCtx, Protocol, Site};
use wherry_testkit::sshd::Sshd;
use wherry_xfer::{ConflictAction, Direction, Engine, EngineConfig, JobState, TransferRequest};

const MIB: u64 = 1024 * 1024;

fn write_random(path: &Path, size: u64, seed: u64) {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut x = seed | 1;
    let mut buf = vec![0u8; MIB as usize];
    let mut left = size;
    while left > 0 {
        for chunk in buf.chunks_mut(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            chunk.copy_from_slice(&x.to_le_bytes()[..chunk.len()]);
        }
        let n = left.min(buf.len() as u64) as usize;
        f.write_all(&buf[..n]).unwrap();
        left -= n as u64;
    }
    f.flush().unwrap();
}

fn sftp_site(sshd: &Sshd) -> Site {
    Site {
        protocol: Protocol::Sftp,
        host: "127.0.0.1".into(),
        port: sshd.port,
        user: sshd.user.clone(),
        auth: AuthKind::KeyFile,
        key_file: Some(sshd.client_key.private.clone()),
        ..Site::default()
    }
}

fn engine(config: EngineConfig) -> Engine {
    let ctx = ConnectCtx::for_tests(Arc::new(AutoPrompter::accept_all()), None);
    let e = Engine::new(tokio::runtime::Handle::current(), Arc::new(ProtocolConnector), ctx, config);
    e.set_snapshot_limit(usize::MAX);
    e
}

fn data_seconds(engine: &Engine, from: usize) -> f64 {
    let lines = engine.log().since(0);
    let line = lines
        .iter()
        .skip(from)
        .map(|l| l.text.clone())
        .find(|t| t.starts_with("File transfer successful"))
        .expect("success line");
    let secs = line.split(" in ").nth(1).and_then(|r| r.split(" s").next()).and_then(|s| s.parse::<f64>().ok());
    secs.unwrap_or_else(|| panic!("no time in {line}"))
}

async fn timed(engine: &Engine, req: TransferRequest) -> (f64, f64) {
    let from = engine.log().since(0).len();
    let start = Instant::now();
    let id = engine.enqueue(req);
    engine.wait_idle().await;
    let wall = start.elapsed().as_secs_f64();
    let snap = engine.snapshot();
    let job = snap.successful.iter().find(|j| j.id == id).unwrap_or_else(|| panic!("job failed: {:?}", snap.failed));
    assert_eq!(job.state, JobState::Done);
    let data = data_seconds(engine, from);
    engine.clear_successful();
    (data, wall)
}

async fn sftp_pair_under_limit(direction: Direction) {
    let sshd = Sshd::start();
    let work = tempfile::tempdir().unwrap();
    let size = 3 * MIB / 2;
    let limit = MIB;
    let config = EngineConfig {
        parallel: 4,
        default_conflict: ConflictAction::Overwrite,
        retries: 0,
        download_limit: if direction == Direction::Download { limit } else { 0 },
        upload_limit: if direction == Direction::Upload { limit } else { 0 },
        ..EngineConfig::default()
    };
    let e = engine(config);
    let site = sftp_site(&sshd);
    let mut reqs = Vec::new();
    for (i, name) in ["one.bin", "two.bin"].iter().enumerate() {
        let local = work.path().join(name);
        let remote = sshd.data.join(name);
        let src = if direction == Direction::Upload { &local } else { &remote };
        write_random(src, size, 10 + i as u64);
        reqs.push(TransferRequest {
            site: site.clone(),
            direction,
            local,
            remote: remote.display().to_string(),
            size: Some(size),
            ..TransferRequest::default()
        });
    }
    let start = Instant::now();
    let ids = e.enqueue_many(reqs);
    tokio::time::sleep(Duration::from_millis(2_600)).await;
    let mid = e.snapshot().speed_bps;
    tokio::time::timeout(Duration::from_secs(60), e.wait_idle()).await.expect("transfers did not finish");
    let total = start.elapsed().as_secs_f64();
    let snap = e.snapshot();
    let expected = 2.0 * size as f64 / limit as f64 - 0.1;
    let log: Vec<String> = e.log().since(0).iter().map(|l| l.text.clone()).collect();
    println!(
        "SFTP {direction:?} of 2 x 1.5 MiB under 1 MiB/s: {total:.2} s (expected {expected:.2} s), queue speed {mid:.0} B/s"
    );
    for id in &ids {
        let j = snap.successful.iter().find(|j| j.id == *id).unwrap_or_else(|| panic!("{:?}\n{log:#?}", snap.failed));
        assert_eq!(j.state, JobState::Done);
        println!("  {} verified: {:?}", j.remote, j.verification);
    }
    assert!(total >= expected - 0.05, "faster than the limit: {total:.2} s");
    assert!(total <= expected * 1.15 + 0.6, "too slow: {total:.2} s");
    assert!((mid - limit as f64).abs() < 0.12 * limit as f64, "queue speed {mid:.0} B/s");
    for name in ["one.bin", "two.bin"] {
        assert_eq!(std::fs::read(work.path().join(name)).unwrap(), std::fs::read(sshd.data.join(name)).unwrap());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd")]
async fn sftp_downloads_share_the_download_limit() {
    sftp_pair_under_limit(Direction::Download).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd")]
async fn sftp_uploads_share_the_upload_limit() {
    sftp_pair_under_limit(Direction::Upload).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn bench_engine_sftp_loopback() {
    let mib: u64 = std::env::var("WHERRY_BENCH_MIB").ok().and_then(|v| v.parse().ok()).unwrap_or(1024);
    let runs: usize = std::env::var("WHERRY_BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let size = mib * MIB;
    let sshd = Sshd::start();
    let work = tempfile::tempdir().unwrap();
    let src = work.path().join("src.bin");
    write_random(&src, size, 3);
    let remote_src = sshd.data.join("src.bin");
    std::fs::copy(&src, &remote_src).unwrap();
    let config = EngineConfig {
        parallel: 1,
        verify_checksums: false,
        preserve_mtime: false,
        default_conflict: ConflictAction::Overwrite,
        retries: 0,
        retry_delay: Duration::from_millis(100),
        ..EngineConfig::default()
    };
    let limit_mib: u64 = std::env::var("WHERRY_BENCH_LIMIT_MIB").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let config = EngineConfig { download_limit: limit_mib * MIB, upload_limit: limit_mib * MIB, ..config };
    let e = engine(config);
    let site = sftp_site(&sshd);
    let mut rows = Vec::new();
    for run in 0..runs {
        for direction in [Direction::Upload, Direction::Download] {
            let req = match direction {
                Direction::Upload => TransferRequest {
                    site: site.clone(),
                    direction,
                    local: src.clone(),
                    remote: sshd.data.join("up.bin").display().to_string(),
                    size: Some(size),
                    ..TransferRequest::default()
                },
                Direction::Download => TransferRequest {
                    site: site.clone(),
                    direction,
                    local: work.path().join("down.bin"),
                    remote: remote_src.display().to_string(),
                    size: Some(size),
                    ..TransferRequest::default()
                },
            };
            let (data, wall) = timed(&e, req).await;
            let mbps = size as f64 / 1e6 / data;
            println!("run {run} {direction:?}: data {data:.3} s ({mbps:.0} MB/s), wall {wall:.3} s");
            rows.push((direction, mbps));
        }
    }
    for d in [Direction::Upload, Direction::Download] {
        let v: Vec<String> = rows.iter().filter(|r| r.0 == d).map(|r| format!("{:.0}", r.1)).collect();
        println!("{d:?} MB/s over {mib} MiB: {}", v.join(", "));
    }
    assert_eq!(std::fs::metadata(sshd.data.join("up.bin")).unwrap().len(), size);
    assert_eq!(std::fs::metadata(work.path().join("down.bin")).unwrap().len(), size);
}
