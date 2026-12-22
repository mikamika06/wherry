mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::*;
use wherry_core::HashKind;
use wherry_xfer::*;

async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < Duration::from_secs(60), "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn find(s: &QueueSnapshot, id: JobId) -> Option<JobView> {
    s.queued.iter().chain(s.failed.iter()).chain(s.successful.iter()).find(|j| j.id == id).cloned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upload_single_file() {
    let env = Env::new(config());
    let bytes = data(1, 700_000);
    write(&env.l("a.bin"), &bytes);
    let id = env.engine.enqueue(env.up("a.bin", "/a.bin"));
    env.idle().await;
    assert_eq!(std::fs::read(env.r("a.bin")).unwrap(), bytes);
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done);
    assert_eq!(j.size, Some(700_000));
    assert_eq!(j.transferred, 700_000);
    assert_eq!(j.verification, Verification::Checksum(HashKind::Sha256));
    assert!(j.started.is_some() && j.finished.is_some());
    let fin = env.engine.take_finished();
    assert_eq!(fin.len(), 1);
    assert_eq!(fin[0].id, id);
    assert!(env.engine.take_finished().is_empty());
    let log = env.log_text();
    assert!(log.contains("Starting upload"), "{log}");
    assert!(log.contains("File transfer successful"), "{log}");
    assert!(log.contains("SHA-256 verified"), "{log}");
    assert!(env.f.sources.lock().unwrap().iter().all(|s| s == "transfer 1"));
    let s = env.engine.snapshot();
    assert_eq!((s.queued_count, s.successful_count, s.failed_count), (0, 1, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_single_file() {
    let env = Env::new(config());
    let bytes = data(2, 1_234_567);
    write(&env.r("dir/b.bin"), &bytes);
    let id = env.engine.enqueue(env.down("/dir/b.bin", "out/b.bin"));
    env.idle().await;
    assert_eq!(std::fs::read(env.l("out/b.bin")).unwrap(), bytes);
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done, "{:?}", j.error);
    assert_eq!(j.verification, Verification::Checksum(HashKind::Sha256));
    assert!(env.log_text().contains("Starting download"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_without_size_stats_source() {
    let env = Env::new(config());
    let bytes = data(3, 10_000);
    write(&env.r("c.bin"), &bytes);
    let mut req = env.down("/c.bin", "c.bin");
    req.size = None;
    req.modified = None;
    let id = env.engine.enqueue(req);
    env.idle().await;
    assert_eq!(std::fs::read(env.l("c.bin")).unwrap(), bytes);
    assert_eq!(env.job(id).size, Some(10_000));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn upload_tree_with_2100_files() {
    let env = Env::new(config());
    env.f.latency_us.store(200, Ordering::SeqCst);
    let files = make_tree(&env.l("src"), 2100, 10);
    let mut req = env.up("src", "/dst");
    req.is_dir = true;
    let id = env.engine.enqueue(req);
    env.idle().await;
    assert_tree(&env.r("dst"), &files);
    let s = env.engine.snapshot();
    assert_eq!(s.successful.len(), 1000);
    assert_eq!(s.successful.last().unwrap().id, id + 2100);
    env.engine.set_snapshot_limit(usize::MAX);
    let s = env.engine.snapshot();
    let dir = find(&s, id).unwrap();
    assert_eq!(dir.state, JobState::Done, "{:?}", dir.error);
    assert!(dir.is_dir);
    assert_eq!(dir.size, Some(files.iter().map(|f| f.1.len() as u64).sum()));
    assert_eq!(s.successful_count, 2101);
    assert_eq!(s.failed_count, 0);
    assert!(s.successful.iter().filter(|j| !j.is_dir).all(|j| j.parent == Some(id)));
    let max_open = env.f.max_open.load(Ordering::SeqCst);
    let max_ops = env.f.max_ops.load(Ordering::SeqCst);
    let max_tr = env.f.max_transfers.load(Ordering::SeqCst);
    println!(
        "upload tree: max open {max_open}, max ops {max_ops}, max transfers {max_tr}, connects {}, mkdirs {}, stats {}",
        env.f.connects.load(Ordering::SeqCst),
        env.f.mkdirs.load(Ordering::SeqCst),
        env.f.stats.load(Ordering::SeqCst)
    );
    assert!(max_open <= 4, "max open {max_open}");
    assert!(max_ops <= 4, "max ops {max_ops}");
    assert!(max_tr >= 2, "parallel transfers were not used: {max_tr}");
    assert!(env.f.connects.load(Ordering::SeqCst) <= 4);
    let dirs = 1 + 1 + 7 + 7 * 5 + 7 * 5 * 3 + 3;
    assert_eq!(env.f.mkdirs.load(Ordering::SeqCst), dirs);
    assert_eq!(env.f.stats.load(Ordering::SeqCst), 2100 + 1, "one verification stat per file and one for the root");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn download_tree_with_2100_files() {
    let env = Env::new(config());
    env.f.latency_us.store(200, Ordering::SeqCst);
    let files = make_tree(&env.r("src"), 2100, 20);
    let mut req = env.down("/src", "dst");
    req.is_dir = true;
    let id = env.engine.enqueue(req);
    env.idle().await;
    assert_tree(&env.l("dst"), &files);
    env.engine.set_snapshot_limit(usize::MAX);
    let s = env.engine.snapshot();
    assert_eq!(find(&s, id).unwrap().state, JobState::Done);
    assert_eq!(s.successful_count, 2101);
    let max_open = env.f.max_open.load(Ordering::SeqCst);
    let max_ops = env.f.max_ops.load(Ordering::SeqCst);
    let max_tr = env.f.max_transfers.load(Ordering::SeqCst);
    println!(
        "download tree: max open {max_open}, max ops {max_ops}, max transfers {max_tr}, lists {}",
        env.f.lists.load(Ordering::SeqCst)
    );
    assert!(max_open <= 4 && max_ops <= 4, "open {max_open} ops {max_ops}");
    assert!(max_tr >= 2);
}

async fn conflict_case(
    direction: Direction,
    action: ConflictAction,
    src: &[u8],
    src_mtime: i64,
    tgt: &[u8],
    tgt_mtime: i64,
) -> (Env, JobView) {
    let mut cfg = config();
    cfg.default_conflict = ConflictAction::Ask;
    let env = Env::new(cfg);
    let (sp, tp) = match direction {
        Direction::Upload => (env.l("x.txt"), env.r("x.txt")),
        Direction::Download => (env.r("x.txt"), env.l("x.txt")),
    };
    write(&sp, src);
    set_mtime(&sp, src_mtime);
    write(&tp, tgt);
    set_mtime(&tp, tgt_mtime);
    let mut req = match direction {
        Direction::Upload => env.up("x.txt", "/x.txt"),
        Direction::Download => env.down("/x.txt", "x.txt"),
    };
    req.conflict = Some(action);
    let id = env.engine.enqueue(req);
    env.idle().await;
    let j = env.job(id);
    (env, j)
}

fn target(env: &Env, d: Direction, name: &str) -> std::path::PathBuf {
    match d {
        Direction::Upload => env.r(name),
        Direction::Download => env.l(name),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conflict_actions_both_directions() {
    let src = data(5, 50_000);
    let other = data(6, 20_000);
    let same_size = data(7, 50_000);
    for d in [Direction::Upload, Direction::Download] {
        let (env, j) = conflict_case(d, ConflictAction::Overwrite, &src, 2_000_000_000, &other, 2_000_000_100).await;
        assert_eq!(j.state, JobState::Done, "{d:?} overwrite {:?}", j.error);
        assert_eq!(std::fs::read(target(&env, d, "x.txt")).unwrap(), src);

        let (env, j) =
            conflict_case(d, ConflictAction::OverwriteIfNewer, &src, 2_000_000_100, &other, 2_000_000_000).await;
        assert_eq!(j.state, JobState::Done, "{d:?} newer");
        assert_eq!(std::fs::read(target(&env, d, "x.txt")).unwrap(), src);

        let (env, j) =
            conflict_case(d, ConflictAction::OverwriteIfNewer, &src, 2_000_000_000, &other, 2_000_000_100).await;
        assert_eq!(j.state, JobState::Skipped, "{d:?} older");
        assert_eq!(std::fs::read(target(&env, d, "x.txt")).unwrap(), other);

        let (env, j) = conflict_case(d, ConflictAction::OverwriteIfDifferentSize, &src, 1, &same_size, 1).await;
        assert_eq!(j.state, JobState::Skipped, "{d:?} same size");
        assert_eq!(std::fs::read(target(&env, d, "x.txt")).unwrap(), same_size);

        let (env, j) = conflict_case(d, ConflictAction::OverwriteIfDifferentSize, &src, 1, &other, 1).await;
        assert_eq!(j.state, JobState::Done, "{d:?} different size");
        assert_eq!(std::fs::read(target(&env, d, "x.txt")).unwrap(), src);

        let (env, j) = conflict_case(d, ConflictAction::Resume, &src, 1, &src[..12_345], 1).await;
        assert_eq!(j.state, JobState::Done, "{d:?} resume {:?}", j.error);
        assert_eq!(j.resumed_from, 12_345);
        assert_eq!(std::fs::read(target(&env, d, "x.txt")).unwrap(), src);

        let (env, j) = conflict_case(d, ConflictAction::Resume, &src, 1, &other[..], 1).await;
        assert_eq!(j.state, JobState::Done, "{d:?} resume onto unrelated data");
        assert_eq!(j.attempts, 1, "{d:?} the checksum catches the bad resume and the retry starts from zero");
        assert_eq!(j.resumed_from, 0);
        assert_eq!(std::fs::read(target(&env, d, "x.txt")).unwrap(), src);

        let (env, j) = conflict_case(d, ConflictAction::Rename, &src, 1, &other, 1).await;
        assert_eq!(j.state, JobState::Done);
        assert_eq!(std::fs::read(target(&env, d, "x.txt")).unwrap(), other);
        assert_eq!(std::fs::read(target(&env, d, "x (1).txt")).unwrap(), src);
        match d {
            Direction::Upload => assert_eq!(j.remote, "/x (1).txt"),
            Direction::Download => assert_eq!(j.local, env.l("x (1).txt")),
        }

        let (env, j) = conflict_case(d, ConflictAction::Skip, &src, 1, &other, 1).await;
        assert_eq!(j.state, JobState::Skipped);
        assert_eq!(std::fs::read(target(&env, d, "x.txt")).unwrap(), other);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_conflict_without_backend_support_overwrites() {
    let src = data(8, 30_000);
    let mut cfg = config();
    cfg.default_conflict = ConflictAction::Resume;
    let env = Env::new(cfg);
    env.f.no_resume.store(true, Ordering::SeqCst);
    write(&env.l("y.bin"), &src);
    write(&env.r("y.bin"), &src[..1000]);
    let id = env.engine.enqueue(env.up("y.bin", "/y.bin"));
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done);
    assert_eq!(j.resumed_from, 0);
    assert_eq!(std::fs::read(env.r("y.bin")).unwrap(), src);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rename_finds_next_free_name() {
    let mut cfg = config();
    cfg.default_conflict = ConflictAction::Rename;
    let env = Env::new(cfg);
    write(&env.l("r.tar.gz"), b"new");
    write(&env.r("r.tar.gz"), b"old0");
    write(&env.r("r.tar (1).gz"), b"old1");
    write(&env.l(".hidden"), b"h");
    write(&env.r(".hidden"), b"x");
    env.engine.enqueue_many(vec![env.up("r.tar.gz", "/r.tar.gz"), env.up(".hidden", "/.hidden")]);
    env.idle().await;
    assert_eq!(std::fs::read(env.r("r.tar (2).gz")).unwrap(), b"new");
    assert_eq!(std::fs::read(env.r("r.tar.gz")).unwrap(), b"old0");
    assert_eq!(std::fs::read(env.r(".hidden (1)")).unwrap(), b"h");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ask_prompts_fifo_while_others_run_and_apply_to_all() {
    let mut cfg = config();
    cfg.default_conflict = ConflictAction::Ask;
    cfg.parallel = 1;
    let env = Env::new(cfg);
    for n in ["a", "b", "c", "d"] {
        write(&env.l(n), format!("new {n}").as_bytes());
        write(&env.r(n), b"old");
    }
    write(&env.l("free"), b"no conflict");
    let mut explicit_ask = env.up("d", "/d");
    explicit_ask.conflict = Some(ConflictAction::Ask);
    let ids = env.engine.enqueue_many(vec![
        env.up("a", "/a"),
        env.up("b", "/b"),
        env.up("free", "/free"),
        env.up("c", "/c"),
        explicit_ask,
    ]);
    let e = env.engine.clone();
    wait_for("free to finish while a prompt is open", || {
        let s = e.snapshot();
        find(&s, ids[2]).is_some_and(|j| j.state == JobState::Done)
    })
    .await;
    let s = env.engine.snapshot();
    let p = s.conflict.clone().expect("prompt");
    assert_eq!(p.job, ids[0]);
    assert_eq!(p.target_path, "/a");
    assert_eq!(p.target_size, 3);
    assert_eq!(p.source_size, Some(5));
    assert!(p.resume_possible);
    assert_eq!(find(&s, ids[1]).unwrap().state, JobState::WaitingForAnswer);
    env.engine
        .answer_conflict(p.id, ConflictAnswer { action: ConflictAction::Skip, rename_to: None, apply_to_all: false });
    wait_for("prompt for b", || e.snapshot().conflict.as_ref().is_some_and(|c| c.job == ids[1])).await;
    let p = env.engine.snapshot().conflict.unwrap();
    env.engine.answer_conflict(
        p.id,
        ConflictAnswer { action: ConflictAction::Overwrite, rename_to: None, apply_to_all: true },
    );
    env.idle().await;
    let s = env.engine.snapshot();
    assert!(s.conflict.is_none());
    assert_eq!(find(&s, ids[0]).unwrap().state, JobState::Skipped);
    for (i, n) in [(1, "b"), (3, "c"), (4, "d")] {
        assert_eq!(find(&s, ids[i]).unwrap().state, JobState::Done);
        assert_eq!(std::fs::read(env.r(n)).unwrap(), format!("new {n}").as_bytes());
    }
    assert_eq!(std::fs::read(env.r("a")).unwrap(), b"old");
    write(&env.l("e"), b"new e");
    write(&env.r("e"), b"old");
    let id = env.engine.enqueue(env.up("e", "/e"));
    wait_for("apply-to-all is forgotten once the queue empties", || e.snapshot().conflict.is_some()).await;
    let p = env.engine.snapshot().conflict.unwrap();
    assert_eq!(p.job, id);
    env.engine.answer_conflict(
        p.id,
        ConflictAnswer { action: ConflictAction::Rename, rename_to: Some("e-renamed".into()), apply_to_all: false },
    );
    env.idle().await;
    assert_eq!(std::fs::read(env.r("e-renamed")).unwrap(), b"new e");
    assert_eq!(std::fs::read(env.r("e")).unwrap(), b"old");
    assert_eq!(env.job(id).remote, "/e-renamed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_download_after_connection_failure() {
    let env = Env::new(config());
    let bytes = data(9, 3_000_000);
    write(&env.r("big.bin"), &bytes);
    env.f.fail_next_after(1_000_000);
    let id = env.engine.enqueue(env.down("/big.bin", "big.bin"));
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done, "{:?}", j.error);
    assert!(std::fs::read(env.l("big.bin")).unwrap() == bytes);
    assert_eq!(j.resumed_from, 1_000_000);
    assert_eq!(j.attempts, 1);
    assert_eq!(env.f.connects.load(Ordering::SeqCst), 2);
    let log = env.log_text();
    assert!(log.contains("Retrying"), "{log}");
    assert!(log.contains("Resuming /big.bin at byte 1000000"), "{log}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failure_after_data_on_a_pooled_connection_counts_as_a_retry() {
    let mut cfg = config();
    cfg.parallel = 1;
    let env = Env::new(cfg);
    write(&env.r("first.bin"), &data(40, 400_000));
    let bytes = data(41, 3_000_000);
    write(&env.r("big.bin"), &bytes);
    env.f.chunk_delay_us.store(20_000, Ordering::SeqCst);
    let first = env.engine.enqueue(env.down("/first.bin", "first.bin"));
    let id = env.engine.enqueue(env.down("/big.bin", "big.bin"));
    let e = env.engine.clone();
    wait_for("first transfer", || find(&e.snapshot(), first).is_some_and(|j| j.transferred > 0)).await;
    env.f.chunk_delay_us.store(0, Ordering::SeqCst);
    env.f.fail_next_after(1_000_000);
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done, "{:?}", j.error);
    assert_eq!(std::fs::read(env.l("big.bin")).unwrap(), bytes);
    assert_eq!((j.attempts, j.resumed_from), (1, 1_000_000));
    assert_eq!(env.f.connects.load(Ordering::SeqCst), 2);
    let log = env.log_text();
    assert!(log.contains("Retrying /big.bin"), "{log}");
    assert!(!log.contains("Idle connection was closed"), "{log}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_upload_after_connection_failure() {
    let env = Env::new(config());
    let bytes = data(10, 2_500_000);
    write(&env.l("big.bin"), &bytes);
    env.f.fail_next_after(777_777);
    let id = env.engine.enqueue(env.up("big.bin", "/big.bin"));
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done, "{:?}", j.error);
    assert!(std::fs::read(env.r("big.bin")).unwrap() == bytes);
    assert_eq!(j.resumed_from, 777_777);
    assert_eq!(j.verification, Verification::Checksum(HashKind::Sha256));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retries_exhausted_then_manual_retry_resumes() {
    let env = Env::new(config());
    let bytes = data(11, 900_000);
    write(&env.r("f.bin"), &bytes);
    env.f.fail_next_after(400_000);
    env.f.fail_transfers.store(3, Ordering::SeqCst);
    let id = env.engine.enqueue(env.down("/f.bin", "f.bin"));
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Failed);
    assert_eq!(j.attempts, 3);
    assert!(j.error.as_deref().unwrap().contains("injected"), "{:?}", j.error);
    let s = env.engine.snapshot();
    assert_eq!(s.failed_count, 1);
    assert_eq!(s.failed[0].id, id);
    env.f.fail_transfers.store(0, Ordering::SeqCst);
    env.engine.retry(id);
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done, "{:?}", j.error);
    assert_eq!(j.resumed_from, 400_000);
    assert!(j.error.is_none());
    assert!(std::fs::read(env.l("f.bin")).unwrap() == bytes);
    let s = env.engine.snapshot();
    assert_eq!((s.failed_count, s.successful_count), (0, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connect_failures_are_retried() {
    let env = Env::new(config());
    write(&env.l("a"), b"abc");
    env.f.fail_connects.store(2, Ordering::SeqCst);
    let id = env.engine.enqueue(env.up("a", "/a"));
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done);
    assert_eq!(j.attempts, 2);
    assert_eq!(env.f.connects.load(Ordering::SeqCst), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_retryable_error_fails_at_once() {
    let env = Env::new(config());
    let mut req = env.down("/missing.bin", "m.bin");
    req.size = Some(10);
    req.modified = Some(1);
    let id = env.engine.enqueue(req);
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Failed);
    assert_eq!(j.attempts, 0);
    assert!(j.error.unwrap().contains("not found"));
    assert!(env.log_text().contains("File transfer failed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn checksum_mismatch_fails() {
    let mut cfg = config();
    cfg.retries = 1;
    let env = Env::new(cfg);
    let bytes = data(12, 100_000);
    write(&env.l("c.bin"), &bytes);
    env.f.wrong_checksum.store(true, Ordering::SeqCst);
    let id = env.engine.enqueue(env.up("c.bin", "/c.bin"));
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Failed);
    assert_eq!(j.attempts, 1);
    assert!(j.error.as_deref().unwrap().contains("checksum mismatch"), "{:?}", j.error);
    assert_eq!(j.resumed_from, 0, "a checksum retry starts from zero");
    assert!(env.log_text().contains("Verification failed"));
    env.f.wrong_checksum.store(false, Ordering::SeqCst);
    env.engine.retry(id);
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done);
    assert_eq!(j.resumed_from, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn checksums_can_be_disabled() {
    let mut cfg = config();
    cfg.verify_checksums = false;
    let env = Env::new(cfg);
    write(&env.l("a"), b"abc");
    env.f.wrong_checksum.store(true, Ordering::SeqCst);
    let id = env.engine.enqueue(env.up("a", "/a"));
    env.idle().await;
    assert_eq!(env.job(id).verification, Verification::SizeOnly);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_running_job_drops_its_connection() {
    let env = Env::new(config());
    write(&env.r("slow.bin"), &data(13, 4_000_000));
    write(&env.r("next.bin"), b"next");
    env.f.chunk_delay_us.store(20_000, Ordering::SeqCst);
    let id = env.engine.enqueue(env.down("/slow.bin", "slow.bin"));
    let e = env.engine.clone();
    wait_for("running with progress", || {
        let s = e.snapshot();
        find(&s, id).is_some_and(|j| j.state == JobState::Running && j.transferred > 1_000_000)
    })
    .await;
    env.engine.cancel(id);
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Cancelled);
    let f = env.f.clone();
    wait_for("connection dropped", || f.open.load(Ordering::SeqCst) == 0).await;
    assert_eq!(env.f.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(env.f.closed.load(Ordering::SeqCst), 0, "a cancelled connection is dropped, not returned");
    env.f.chunk_delay_us.store(0, Ordering::SeqCst);
    let id2 = env.engine.enqueue(env.down("/next.bin", "next.bin"));
    env.idle().await;
    assert_eq!(env.job(id2).state, JobState::Done);
    assert_eq!(env.f.connects.load(Ordering::SeqCst), 2);
    env.engine.retry(id);
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Done);
    assert!(j.resumed_from > 0, "retry after cancel resumes");
    assert!(std::fs::read(env.l("slow.bin")).unwrap() == data(13, 4_000_000));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_queued_and_directory_jobs() {
    let mut cfg = config();
    cfg.parallel = 1;
    let env = Env::new(cfg);
    let files = make_tree(&env.l("src"), 300, 30);
    env.f.latency_us.store(3000, Ordering::SeqCst);
    let mut req = env.up("src", "/dst");
    req.is_dir = true;
    write(&env.l("later"), b"later");
    let ids = env.engine.enqueue_many(vec![req, env.up("later", "/later")]);
    env.engine.cancel(ids[1]);
    let e = env.engine.clone();
    wait_for("some children done", || e.snapshot().successful_count >= 5).await;
    env.engine.cancel(ids[0]);
    env.idle().await;
    let s = env.engine.snapshot();
    assert_eq!(find(&s, ids[0]).unwrap().state, JobState::Cancelled);
    assert_eq!(find(&s, ids[1]).unwrap().state, JobState::Cancelled);
    assert!(!env.r("later").exists());
    let children: Vec<&JobView> =
        s.successful.iter().chain(s.failed.iter()).filter(|j| j.parent == Some(ids[0])).collect();
    assert!(children.iter().any(|j| j.state == JobState::Cancelled));
    assert!(children.iter().all(|j| j.state.is_finished()));
    assert!(s.successful_count < files.len());
    assert_eq!(s.queued_count, 0);
    env.f.latency_us.store(0, Ordering::SeqCst);
    env.engine.retry(ids[0]);
    env.idle().await;
    let s = env.engine.snapshot();
    assert_eq!(find(&s, ids[0]).unwrap().state, JobState::Done, "{:?}", find(&s, ids[0]).unwrap().error);
    assert_tree(&env.r("dst"), &files);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_all_stops_everything() {
    let env = Env::new(config());
    let mut reqs = Vec::new();
    for i in 0..50 {
        write(&env.l(&format!("f{i}")), &data(i, 100_000));
        reqs.push(env.up(&format!("f{i}"), &format!("/f{i}")));
    }
    env.f.chunk_delay_us.store(5_000, Ordering::SeqCst);
    env.engine.enqueue_many(reqs);
    let f = env.f.clone();
    wait_for("transfers running", || f.transfers.load(Ordering::SeqCst) > 0).await;
    env.engine.cancel_all();
    env.idle().await;
    let s = env.engine.snapshot();
    assert_eq!(s.failed_count + s.successful_count, 50);
    assert!(s.failed_count >= 40);
    wait_for("connections gone", || f.open.load(Ordering::SeqCst) == 0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_stops_new_jobs_and_running_ones_finish() {
    let mut cfg = config();
    cfg.parallel = 1;
    let env = Env::new(cfg);
    write(&env.l("slow"), &data(14, 1_000_000));
    write(&env.l("b"), b"b");
    write(&env.l("c"), b"c");
    env.f.chunk_delay_us.store(20_000, Ordering::SeqCst);
    let first = env.engine.enqueue(env.up("slow", "/slow"));
    let f = env.f.clone();
    wait_for("first running", || f.transfers.load(Ordering::SeqCst) == 1).await;
    env.engine.set_paused(true);
    assert!(env.engine.is_paused());
    let ids = env.engine.enqueue_many(vec![env.up("b", "/b"), env.up("c", "/c")]);
    let e = env.engine.clone();
    wait_for("running job finishes while paused", || {
        find(&e.snapshot(), first).is_some_and(|j| j.state == JobState::Done)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let s = env.engine.snapshot();
    assert!(ids.iter().all(|id| find(&s, *id).unwrap().state == JobState::Queued));
    assert!(!env.engine.is_idle());
    env.engine.set_paused(false);
    env.idle().await;
    assert_eq!(std::fs::read(env.r("c")).unwrap(), b"c");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mtime_is_preserved_both_ways() {
    let env = Env::new(config());
    write(&env.l("up.txt"), b"up");
    set_mtime(&env.l("up.txt"), 1_000_000_000);
    write(&env.r("down.txt"), b"down");
    set_mtime(&env.r("down.txt"), 1_100_000_000);
    env.engine.enqueue_many(vec![env.up("up.txt", "/up.txt"), env.down("/down.txt", "down.txt")]);
    env.idle().await;
    assert_eq!(mtime(&env.r("up.txt")), 1_000_000_000);
    assert_eq!(mtime(&env.l("down.txt")), 1_100_000_000);
    assert_eq!(env.f.set_mtimes.load(Ordering::SeqCst), 1);

    let mut cfg = config();
    cfg.preserve_mtime = false;
    let env = Env::new(cfg);
    write(&env.l("up.txt"), b"up");
    set_mtime(&env.l("up.txt"), 1_000_000_000);
    env.engine.enqueue(env.up("up.txt", "/up.txt"));
    env.idle().await;
    assert_ne!(mtime(&env.r("up.txt")), 1_000_000_000);
    assert_eq!(env.f.set_mtimes.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transfer_log_lines() {
    let dir = tempfile::tempdir().unwrap();
    let logp = dir.path().join("logs/transfers.log");
    let mut cfg = config();
    cfg.transfer_log = Some(logp.clone());
    cfg.default_conflict = ConflictAction::Skip;
    let env = Env::new(cfg);
    write(&env.l("a"), &data(15, 2048));
    write(&env.l("b"), b"bb");
    write(&env.r("b"), b"exists");
    write(&env.r("c"), b"ccc");
    env.engine.enqueue_many(vec![env.up("a", "/a"), env.up("b", "/b"), env.down("/c", "c")]);
    env.idle().await;
    let text = std::fs::read_to_string(&logp).unwrap();
    let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(lines.len(), 3, "{text}");
    for l in &lines {
        assert_eq!(l.len(), 10, "{l:?}");
        assert!(l[0].len() == 24 && l[0].ends_with('Z') && l[0].starts_with("20"), "{}", l[0]);
        assert_eq!(l[2], "test site");
    }
    let a = lines.iter().find(|l| l[3] == "/a").unwrap();
    assert_eq!((a[1], a[5], a[8], a[9]), ("upload", "2048", "done", "SHA-256"));
    assert_eq!(a[4], env.l("a").display().to_string());
    let b = lines.iter().find(|l| l[3] == "/b").unwrap();
    assert_eq!((b[5], b[8], b[9]), ("0", "skipped", "none"));
    let c = lines.iter().find(|l| l[3] == "/c").unwrap();
    assert_eq!((c[1], c[5], c[8]), ("download", "3", "done"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connections_are_reused_and_closed_when_idle() {
    let mut cfg = config();
    cfg.parallel = 2;
    let env = Env::new(cfg);
    let mut reqs = Vec::new();
    for i in 0..40 {
        write(&env.l(&format!("f{i}")), &data(100 + i, 1000));
        reqs.push(env.up(&format!("f{i}"), &format!("/f{i}")));
    }
    env.engine.enqueue_many(reqs);
    env.idle().await;
    assert!(env.f.connects.load(Ordering::SeqCst) <= 2);
    let f = env.f.clone();
    wait_for("idle connections closed", || f.open.load(Ordering::SeqCst) == 0).await;
    assert_eq!(env.f.closed.load(Ordering::SeqCst), env.f.connects.load(Ordering::SeqCst));
    assert_eq!(env.engine.open_connections(), 0);
    let mut sources = env.f.sources.lock().unwrap().clone();
    sources.sort();
    assert!(sources.iter().all(|s| s == "transfer 1" || s == "transfer 2"), "{sources:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_connection_closes_after_timeout_while_queue_waits() {
    let mut cfg = config();
    cfg.default_conflict = ConflictAction::Ask;
    let env = Env::new(cfg);
    env.engine.set_idle_timeout(Duration::from_millis(300));
    write(&env.l("a"), b"a");
    write(&env.r("a"), b"old");
    let id = env.engine.enqueue(env.up("a", "/a"));
    let e = env.engine.clone();
    wait_for("prompt", || e.snapshot().conflict.is_some()).await;
    let f = env.f.clone();
    assert_eq!(f.open.load(Ordering::SeqCst), 1);
    wait_for("idle close", || f.closed.load(Ordering::SeqCst) == 1).await;
    assert_eq!(env.engine.open_connections(), 0);
    let p = env.engine.snapshot().conflict.unwrap();
    env.engine.answer_conflict(
        p.id,
        ConflictAnswer { action: ConflictAction::Overwrite, rename_to: None, apply_to_all: false },
    );
    env.idle().await;
    assert_eq!(env.job(id).state, JobState::Done);
    assert_eq!(env.f.connects.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn set_parallel_changes_limit_live() {
    let mut cfg = config();
    cfg.parallel = 1;
    let env = Env::new(cfg);
    let mut reqs = Vec::new();
    for i in 0..30 {
        write(&env.l(&format!("f{i}")), &data(200 + i, 200_000));
        reqs.push(env.up(&format!("f{i}"), &format!("/f{i}")));
    }
    env.f.chunk_delay_us.store(5_000, Ordering::SeqCst);
    env.engine.enqueue_many(reqs);
    let f = env.f.clone();
    wait_for("one running", || f.transfers.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(env.f.max_transfers.load(Ordering::SeqCst), 1);
    env.engine.set_parallel(3);
    assert_eq!(env.engine.parallel(), 3);
    wait_for("three running", || f.transfers.load(Ordering::SeqCst) == 3).await;
    env.engine.set_parallel(2);
    env.idle().await;
    assert_eq!(env.f.max_open.load(Ordering::SeqCst), 3);
    assert!(env.f.max_transfers.load(Ordering::SeqCst) <= 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn directory_failure_and_retry() {
    let env = Env::new(config());
    let files = make_tree(&env.l("src"), 40, 40);
    std::fs::create_dir_all(env.r("dst").join(&files[3].0)).unwrap();
    let mut req = env.up("src", "/dst");
    req.is_dir = true;
    let id = env.engine.enqueue(req);
    env.idle().await;
    let s = env.engine.snapshot();
    let d = find(&s, id).unwrap();
    assert_eq!(d.state, JobState::Failed);
    assert!(d.error.as_deref().unwrap().contains("1 of 40 files failed"), "{:?}", d.error);
    assert_eq!(s.failed_count, 2);
    std::fs::remove_dir(env.r("dst").join(&files[3].0)).unwrap();
    env.engine.retry(id);
    env.idle().await;
    let s = env.engine.snapshot();
    assert_eq!(find(&s, id).unwrap().state, JobState::Done);
    assert_eq!((s.failed_count, s.successful_count), (0, 41));
    assert_tree(&env.r("dst"), &files);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn missing_upload_directory_fails() {
    let env = Env::new(config());
    let mut req = env.up("nope", "/x");
    req.is_dir = true;
    let id = env.engine.enqueue(req);
    env.idle().await;
    let j = env.job(id);
    assert_eq!(j.state, JobState::Failed);
    assert!(j.error.unwrap().contains("scan failed"));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn symlinks_are_followed_without_loops() {
    let env = Env::new(config());
    write(&env.l("src/real/a.txt"), b"a");
    write(&env.l("outside/o.txt"), b"o");
    write(&env.l("target.txt"), b"t");
    std::os::unix::fs::symlink(env.l("src"), env.l("src/real/loop")).unwrap();
    std::os::unix::fs::symlink(env.l("outside"), env.l("src/linked")).unwrap();
    std::os::unix::fs::symlink(env.l("target.txt"), env.l("src/file-link.txt")).unwrap();
    let mut req = env.up("src", "/dst");
    req.is_dir = true;
    let id = env.engine.enqueue(req);
    env.idle().await;
    assert_eq!(env.job(id).state, JobState::Done, "{:?}", env.job(id).error);
    assert_eq!(std::fs::read(env.r("dst/real/a.txt")).unwrap(), b"a");
    assert_eq!(std::fs::read(env.r("dst/linked/o.txt")).unwrap(), b"o");
    assert_eq!(std::fs::read(env.r("dst/file-link.txt")).unwrap(), b"t");
    assert!(!env.r("dst/real/loop").exists());

    let mut req = env.down("/dst", "back");
    req.is_dir = true;
    std::os::unix::fs::symlink(env.r("dst"), env.r("dst/real/rloop")).unwrap();
    std::os::unix::fs::symlink("../linked", env.r("dst/real/rel")).unwrap();
    let id = env.engine.enqueue(req);
    env.idle().await;
    assert_eq!(env.job(id).state, JobState::Done, "{:?}", env.job(id).error);
    assert_eq!(std::fs::read(env.l("back/real/a.txt")).unwrap(), b"a");
    assert_eq!(std::fs::read(env.l("back/linked/o.txt")).unwrap(), b"o");
    assert!(!env.l("back/real/rel").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notifications_are_throttled() {
    let env = Env::new(config());
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    env.engine.set_notify(Arc::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
    }));
    write(&env.l("slow"), &data(16, 4_000_000));
    env.f.chunk_delay_us.store(20_000, Ordering::SeqCst);
    let start = Instant::now();
    let v0 = env.engine.version();
    env.engine.enqueue(env.up("slow", "/slow"));
    env.idle().await;
    let secs = start.elapsed().as_secs_f64();
    let n = count.load(Ordering::SeqCst);
    println!("{n} notifications in {secs:.2} s, version {} -> {}", v0, env.engine.version());
    assert!(secs > 0.5);
    assert!((n as f64) < secs * 12.0 + 10.0, "{n} notifications in {secs} s");
    assert!(n >= 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn speed_and_eta_are_reported() {
    let env = Env::new(config());
    write(&env.l("slow"), &data(17, 3_000_000));
    env.f.chunk_delay_us.store(10_000, Ordering::SeqCst);
    let id = env.engine.enqueue(env.up("slow", "/slow"));
    let e = env.engine.clone();
    wait_for("speed", || {
        let s = e.snapshot();
        s.speed_bps > 0.0 && find(&s, id).is_some_and(|j| j.speed_bps > 0.0 && j.eta_secs.is_some())
    })
    .await;
    let s = env.engine.snapshot();
    let j = find(&s, id).unwrap();
    println!("speed {:.0} B/s, eta {:?}, total {:.0}", j.speed_bps, j.eta_secs, s.speed_bps);
    assert!(j.speed_bps > 100_000.0 && j.speed_bps < 50_000_000.0);
    assert_eq!(s.total_bytes, 3_000_000);
    assert!(s.done_bytes > 0);
    env.engine.cancel(id);
    env.idle().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_and_clear_lists() {
    let mut cfg = config();
    cfg.retries = 0;
    let env = Env::new(cfg);
    write(&env.l("a"), b"a");
    write(&env.l("b"), b"b");
    let mut bad = env.down("/missing", "m");
    bad.size = Some(1);
    bad.modified = Some(1);
    let ids = env.engine.enqueue_many(vec![env.up("a", "/a"), env.up("b", "/b"), bad]);
    env.idle().await;
    let s = env.engine.snapshot();
    assert_eq!((s.successful_count, s.failed_count), (2, 1));
    env.engine.remove(ids[0]);
    assert_eq!(env.engine.snapshot().successful_count, 1);
    env.engine.clear_failed();
    let s = env.engine.snapshot();
    assert_eq!((s.successful_count, s.failed_count), (1, 0));
    env.engine.clear_successful();
    let s = env.engine.snapshot();
    assert!(s.successful.is_empty() && s.failed.is_empty() && s.queued.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn snapshot_with_20000_queued_jobs() {
    let env = Env::new(config());
    env.engine.set_paused(true);
    env.engine.set_snapshot_limit(usize::MAX);
    let reqs: Vec<TransferRequest> = (0..20_000)
        .map(|i| {
            let mut r = env.up(&format!("dir/file{i:05}.bin"), &format!("/remote/dir/file{i:05}.bin"));
            r.size = Some(1000 + i as u64);
            r
        })
        .collect();
    let t = Instant::now();
    env.engine.enqueue_many(reqs);
    let enqueue = t.elapsed();
    let t = Instant::now();
    let s = env.engine.snapshot();
    let build = t.elapsed();
    assert_eq!(s.queued.len(), 20_000);
    assert_eq!(s.queued_count, 20_000);
    let t = Instant::now();
    for _ in 0..10 {
        let _ = env.engine.snapshot_shared();
    }
    let shared = t.elapsed() / 10;
    let t = Instant::now();
    let v = env.engine.version();
    for _ in 0..100 {
        assert_eq!(env.engine.version(), v);
    }
    let version = t.elapsed() / 100;
    let t = Instant::now();
    let _ = env.engine.snapshot();
    let cached_clone = t.elapsed();
    env.engine.set_snapshot_limit(1000);
    let t = Instant::now();
    let s = env.engine.snapshot();
    let limited = t.elapsed();
    let t = Instant::now();
    let _ = env.engine.snapshot();
    let limited_clone = t.elapsed();
    assert_eq!(s.queued.len(), 1000);
    assert_eq!(s.queued[0].id, 1);
    assert_eq!(s.queued_count, 20_000);
    assert_eq!(s.total_bytes, (0..20_000u64).map(|i| 1000 + i).sum::<u64>());
    println!(
        "20000 jobs: enqueue_many {enqueue:?}, first snapshot {build:?}, cached snapshot_shared {shared:?}, version() {version:?}, cached snapshot clone {cached_clone:?}, limit 1000: rebuild {limited:?}, cached clone {limited_clone:?}"
    );
    assert!(build < Duration::from_millis(500), "snapshot build took {build:?}");
    assert!(shared < Duration::from_millis(1), "cached snapshot took {shared:?}");
    assert!(limited < Duration::from_millis(100), "limited snapshot took {limited:?}");
    env.engine.cancel_all();
    env.idle().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore]
async fn bench_10000_small_files() {
    for parallel in [1usize, 4, 8] {
        let mut cfg = config();
        cfg.parallel = parallel;
        let env = Env::new(cfg);
        let mut reqs = Vec::new();
        for i in 0..10_000 {
            let rel = format!("d{}/f{i}.bin", i % 100);
            write(&env.l(&rel), &data(i, 512));
            reqs.push(env.up(&rel, &format!("/{rel}")));
        }
        let t = Instant::now();
        env.engine.enqueue_many(reqs);
        env.idle().await;
        let secs = t.elapsed().as_secs_f64();
        let s = env.engine.snapshot();
        assert_eq!(s.successful_count, 10_000);
        println!(
            "parallel {parallel}: 10000 files of 512 B (upload, checksum on) in {secs:.2} s = {:.0} files/s",
            10_000.0 / secs
        );
        let mut cfg = config();
        cfg.parallel = parallel;
        cfg.verify_checksums = false;
        cfg.preserve_mtime = false;
        let env2 = Env::new(cfg);
        let files = make_tree(&env2.l("src"), 10_000, 99);
        let mut req = env2.up("src", "/dst");
        req.is_dir = true;
        let t = Instant::now();
        env2.engine.enqueue(req);
        env2.idle().await;
        let secs = t.elapsed().as_secs_f64();
        assert_eq!(env2.engine.snapshot().successful_count, 10_001);
        assert_tree(&env2.r("dst"), &files);
        println!(
            "parallel {parallel}: directory upload of 10000 files (scan included, no checksum) in {secs:.2} s = {:.0} files/s",
            10_000.0 / secs
        );
    }
}

#[test]
fn engine_is_send_and_sync() {
    fn check<T: Send + Sync + Clone + 'static>() {}
    check::<Engine>();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn empty_directories_both_ways() {
    let env = Env::new(config());
    std::fs::create_dir_all(env.l("empty-up")).unwrap();
    std::fs::create_dir_all(env.r("empty-down/inner")).unwrap();
    let mut up = env.up("empty-up", "/a/b/empty-up");
    up.is_dir = true;
    let mut down = env.down("/empty-down", "x/empty-down");
    down.is_dir = true;
    let ids = env.engine.enqueue_many(vec![up, down]);
    env.idle().await;
    assert!(env.r("a/b/empty-up").is_dir());
    assert!(env.l("x/empty-down/inner").is_dir());
    for id in ids {
        let j = env.job(id);
        assert_eq!(j.state, JobState::Done, "{:?}", j.error);
        assert_eq!(j.size, Some(0));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn config_can_be_changed_live() {
    let env = Env::new(config());
    let mut cfg = env.engine.config();
    assert_eq!(cfg.default_conflict, ConflictAction::Overwrite);
    cfg.default_conflict = ConflictAction::Skip;
    cfg.verify_checksums = false;
    env.engine.set_config(cfg);
    write(&env.l("a"), b"new");
    write(&env.r("a"), b"old");
    write(&env.l("b"), b"bbb");
    let ids = env.engine.enqueue_many(vec![env.up("a", "/a"), env.up("b", "/b")]);
    env.idle().await;
    assert_eq!(env.job(ids[0]).state, JobState::Skipped);
    assert_eq!(env.job(ids[1]).verification, Verification::SizeOnly);
    assert_eq!(std::fs::read(env.r("a")).unwrap(), b"old");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn directory_progress_is_aggregated() {
    let mut cfg = config();
    cfg.parallel = 2;
    let env = Env::new(cfg);
    for i in 0..6 {
        write(&env.r(&format!("tree/f{i}")), &data(300 + i, 400_000));
    }
    env.f.chunk_delay_us.store(20_000, Ordering::SeqCst);
    let mut req = env.down("/tree", "tree");
    req.is_dir = true;
    let id = env.engine.enqueue(req);
    let e = env.engine.clone();
    wait_for("directory progress", || {
        let s = e.snapshot();
        find(&s, id).is_some_and(|j| j.state == JobState::Running && j.transferred > 0 && j.speed_bps > 0.0)
    })
    .await;
    let s = env.engine.snapshot();
    let d = find(&s, id).unwrap();
    assert_eq!(d.size, Some(2_400_000));
    assert!(d.transferred < 2_400_000);
    assert_eq!(s.total_bytes, s.queued.iter().filter(|j| !j.is_dir).map(|j| j.size.unwrap()).sum::<u64>());
    env.idle().await;
    let d = env.job(id);
    assert_eq!((d.state, d.transferred), (JobState::Done, 2_400_000));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn directory_speed_stays_up_with_small_files() {
    let mut cfg = config();
    cfg.parallel = 2;
    let env = Env::new(cfg);
    for i in 0..60 {
        write(&env.r(&format!("small/f{i:02}")), &data(500 + i, 100_000));
    }
    env.f.chunk_delay_us.store(5_000, Ordering::SeqCst);
    let mut req = env.down("/small", "small");
    req.is_dir = true;
    let id = env.engine.enqueue(req);
    let e = env.engine.clone();
    wait_for("directory speed", || find(&e.snapshot(), id).is_some_and(|j| j.speed_bps > 0.0)).await;
    let (mut seen, mut blank) = (0, 0);
    loop {
        let j = find(&env.engine.snapshot(), id).unwrap();
        if j.state.is_finished() {
            break;
        }
        if j.state == JobState::Running {
            seen += 1;
            if j.speed_bps <= 0.0 || j.eta_secs.is_none() {
                blank += 1;
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(seen > 10, "only {seen} snapshots while running");
    assert_eq!(blank, 0, "{blank} of {seen} snapshots showed no speed or ETA");
    env.idle().await;
    assert_eq!(env.job(id).state, JobState::Done);
}
