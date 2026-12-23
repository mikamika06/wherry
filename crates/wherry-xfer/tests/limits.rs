mod common;

use std::time::{Duration, Instant, SystemTime};

use common::*;
use wherry_xfer::*;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * 1024;
const BURST_SECS: f64 = 0.1;

fn limited(download: u64, upload: u64) -> EngineConfig {
    EngineConfig { download_limit: download, upload_limit: upload, ..config() }
}

fn finished_after(env: &Env, id: JobId, t0: SystemTime) -> f64 {
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done, "{:?}", j.error);
    j.finished.unwrap().duration_since(t0).unwrap().as_secs_f64()
}

async fn speed_at(env: &Env, start: Instant, at: Duration) -> f64 {
    tokio::time::sleep(at.saturating_sub(start.elapsed())).await;
    env.engine.snapshot().speed_bps
}

async fn two_parallel_jobs(direction: Direction) {
    let env = Env::new(match direction {
        Direction::Download => limited(MIB, 0),
        Direction::Upload => limited(0, MIB),
    });
    let size = 1_280 * KIB as usize;
    let mut reqs = Vec::new();
    for (i, name) in ["a.bin", "b.bin"].iter().enumerate() {
        let bytes = data(40 + i as u64, size);
        match direction {
            Direction::Download => {
                write(&env.r(name), &bytes);
                reqs.push(env.down(&format!("/{name}"), name));
            }
            Direction::Upload => {
                write(&env.l(name), &bytes);
                reqs.push(env.up(name, &format!("/{name}")));
            }
        }
    }
    let t0 = SystemTime::now();
    let start = Instant::now();
    let ids = env.engine.enqueue_many(reqs);
    let mid = speed_at(&env, start, Duration::from_millis(2_100)).await;
    env.idle().await;
    let total = start.elapsed().as_secs_f64();
    let expected = 2.0 * size as f64 / MIB as f64 - BURST_SECS;
    let finish: Vec<f64> = ids.iter().map(|&id| finished_after(&env, id, t0)).collect();
    println!(
        "{direction:?}: expected {expected:.2} s, took {total:.2} s, jobs done at {finish:?}, speed at 2.1 s {mid:.0} B/s"
    );
    assert!(total >= expected - 0.05, "faster than the limit: {total:.2} s < {expected:.2} s");
    assert!(total <= expected * 1.15 + 0.3, "too slow: {total:.2} s for {expected:.2} s");
    for f in &finish {
        assert!(*f >= expected * 0.85, "one job ran ahead of the other: {finish:?}");
    }
    assert!((mid - MIB as f64).abs() < 0.12 * MIB as f64, "queue speed {mid:.0} B/s under a 1 MiB/s limit");
    assert!(env.f.max_transfers.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    for name in ["a.bin", "b.bin"] {
        assert_eq!(std::fs::read(env.r(name)).unwrap(), std::fs::read(env.l(name)).unwrap());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_limit_is_shared_by_parallel_jobs() {
    two_parallel_jobs(Direction::Download).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upload_limit_is_shared_by_parallel_jobs() {
    two_parallel_jobs(Direction::Upload).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raising_the_limit_mid_transfer_speeds_it_up() {
    let env = Env::new(limited(512 * KIB, 0));
    write(&env.r("big"), &data(50, 4 * MIB as usize));
    let start = Instant::now();
    let id = env.engine.enqueue(env.down("/big", "big"));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let before = env.job(id).transferred;
    env.engine.set_config(limited(4 * MIB, 0));
    env.idle().await;
    let total = start.elapsed().as_secs_f64();
    let rest = (4 * MIB - before.min(4 * MIB)) as f64 / (4 * MIB) as f64;
    println!(
        "raised after 1 s at {before} bytes, finished at {total:.2} s (remaining part {rest:.2} s at the new limit)"
    );
    assert!(before < 700 * KIB, "{before} bytes after 1 s at 512 KiB/s");
    assert!(total < 1.0 + rest + 0.6, "{total:.2} s");
    assert_eq!(env.job(id).state, JobState::Done);
    assert_eq!(std::fs::read(env.l("big")).unwrap(), std::fs::read(env.r("big")).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lowering_and_lifting_the_limit_mid_transfer() {
    let env = Env::new(limited(0, 4 * MIB));
    write(&env.l("big"), &data(51, 24 * MIB as usize));
    let id = env.engine.enqueue(env.up("big", "/big"));
    tokio::time::sleep(Duration::from_millis(600)).await;
    let mut cfg = env.engine.config();
    cfg.upload_limit = 256 * KIB;
    env.engine.set_config(cfg.clone());
    tokio::time::sleep(Duration::from_millis(400)).await;
    let a = (Instant::now(), env.job(id).transferred);
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let b = (Instant::now(), env.job(id).transferred);
    let rate = (b.1 - a.1) as f64 / (b.0 - a.0).as_secs_f64();
    println!("after lowering to 256 KiB/s: {rate:.0} B/s");
    assert!((rate - 256.0 * KIB as f64).abs() < 0.2 * 256.0 * KIB as f64, "{rate:.0} B/s");
    let lifted = Instant::now();
    cfg.upload_limit = 0;
    env.engine.set_config(cfg);
    env.idle().await;
    let rest = lifted.elapsed().as_secs_f64();
    println!("lifted the limit with {} bytes left: done in {rest:.2} s", 24 * MIB - b.1);
    assert!(rest < 3.0, "{rest:.2} s after the limit was lifted");
    assert_eq!(env.job(id).state, JobState::Done);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_limit_on_one_direction_leaves_the_other_alone() {
    let env = Env::new(limited(0, 16 * KIB));
    write(&env.r("big"), &data(52, 32 * MIB as usize));
    let start = Instant::now();
    let id = env.engine.enqueue(env.down("/big", "big"));
    env.idle().await;
    let t = start.elapsed().as_secs_f64();
    println!("32 MiB download with only an upload limit: {t:.2} s");
    assert_eq!(env.job(id).state, JobState::Done);
    assert!(t < 5.0, "{t:.2} s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_very_low_limit_still_moves_progress_every_second() {
    let env = Env::new(limited(8 * KIB, 0));
    write(&env.r("small"), &data(53, 256 * KIB as usize));
    let id = env.engine.enqueue(env.down("/small", "small"));
    let mut seen = Vec::new();
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        seen.push(env.job(id).transferred);
    }
    println!("progress at 8 KiB/s, every 0.5 s: {seen:?}");
    assert!(seen.windows(2).all(|w| w[1] > w[0]), "{seen:?}");
    assert!(seen[5] < 40 * KIB, "{seen:?}");
    env.engine.cancel(id);
    env.idle().await;
}
