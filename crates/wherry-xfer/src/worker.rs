use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader, BufWriter};
use wherry_core::{Caps, Error, LogLevel, Result, Site, hash, path};

use crate::api::*;
use crate::conflict::{self, Decision};
use crate::engine::Inner;
use crate::limit::Throttled;
use crate::pool::{self, Conn};
use crate::scan;
use crate::state::Live;
use crate::tlog::human_bytes;

const BUF: usize = 256 * 1024;

pub(crate) struct Slot {
    inner: Arc<Inner>,
    id: JobId,
    epoch: u64,
    completed: bool,
}

impl Slot {
    pub fn new(inner: Arc<Inner>, id: JobId, epoch: u64) -> Slot {
        Slot { inner, id, epoch, completed: false }
    }

    pub async fn run(mut self) {
        let inner = self.inner.clone();
        let is_dir = inner.with_state(|s, _| s.current(self.id, self.epoch).map(|j| j.dir.is_some()));
        match is_dir {
            Some(true) => scan::run(&inner, self.id, self.epoch).await,
            Some(false) => run_file(&inner, self.id, self.epoch).await,
            None => {}
        }
        self.completed = true;
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let (id, epoch, completed) = (self.id, self.epoch, self.completed);
        self.inner.with_state(|s, fx| {
            s.running = s.running.saturating_sub(1);
            let Some(j) = s.current(id, epoch) else { return };
            j.abort = None;
            let st = j.view.state;
            if !completed && !matches!(st, JobState::WaitingForAnswer | JobState::Queued) {
                let source = j.source.clone();
                fx.log(LogLevel::Error, &source, format!("Transfer task for {} stopped unexpectedly", j.name()));
                s.finish(id, JobState::Failed, Some("transfer task stopped unexpectedly".into()), fx);
            }
        });
    }
}

pub(crate) fn io_err(e: std::io::Error, p: &Path) -> Error {
    match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(p.display().to_string()),
        std::io::ErrorKind::PermissionDenied => Error::PermissionDenied(p.display().to_string()),
        std::io::ErrorKind::AlreadyExists => Error::AlreadyExists(p.display().to_string()),
        _ => Error::Io(e),
    }
}

pub(crate) fn mtime_secs(m: &std::fs::Metadata) -> Option<i64> {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64)
}

pub(crate) fn backoff(base: Duration, n: u32) -> Duration {
    let cap = Duration::from_secs(30);
    let factor = 1u32.checked_shl(n.min(20)).unwrap_or(u32::MAX);
    base.checked_mul(factor).unwrap_or(cap).min(cap)
}

struct Plan {
    site: Arc<Site>,
    direction: Direction,
    local: PathBuf,
    remote: String,
    size: Option<u64>,
    modified: Option<i64>,
    conflict: Option<ConflictAction>,
    decided: Option<(ConflictAction, Option<String>)>,
    attempts: u32,
    source: String,
    progress: Arc<AtomicU64>,
    dir_moved: Option<Arc<AtomicU64>>,
    data_from: Option<u64>,
    cfg: EngineConfig,
}

impl Plan {
    fn name(&self) -> String {
        match self.direction {
            Direction::Upload => self.local.display().to_string(),
            Direction::Download => self.remote.clone(),
        }
    }

    fn target(&self) -> String {
        match self.direction {
            Direction::Upload => self.remote.clone(),
            Direction::Download => self.local.display().to_string(),
        }
    }
}

enum Outcome {
    Done(Verification),
    Skipped(String),
    Waiting,
}

enum Resolved {
    Offset(u64),
    Skip(String),
    Ask,
}

struct TargetInfo {
    size: u64,
    modified: Option<i64>,
    is_dir: bool,
}

async fn run_file(inner: &Arc<Inner>, id: JobId, epoch: u64) {
    let plan = inner.with_state(|s, _| {
        let cfg = s.config.clone();
        let dir_moved = s
            .jobs
            .get(&id)
            .and_then(|j| j.view.parent)
            .and_then(|p| s.jobs.get(&p))
            .and_then(|p| p.dir.as_ref())
            .map(|d| d.moved.clone());
        let j = s.current(id, epoch)?;
        Some(Plan {
            site: j.site.clone(),
            direction: j.view.direction,
            local: j.view.local.clone(),
            remote: j.view.remote.clone(),
            size: j.view.size,
            modified: j.modified,
            conflict: j.conflict,
            decided: j.decided.take(),
            attempts: j.view.attempts,
            source: j.source.clone(),
            progress: Arc::new(AtomicU64::new(j.view.transferred)),
            dir_moved,
            data_from: None,
            cfg,
        })
    });
    let Some(mut plan) = plan else { return };
    let mut conn: Option<Conn> = None;
    let mut free_retry = true;
    let result = loop {
        let mut reused = false;
        plan.data_from = None;
        let r = match connect(inner, id, epoch, &mut plan, &mut conn).await {
            Ok(()) => {
                let c = conn.as_mut().expect("connection");
                reused = c.reused;
                let r = attempt(inner, id, epoch, &mut plan, c).await;
                c.reused = false;
                r
            }
            Err(e) => Err(e),
        };
        match r {
            Ok(o) => break Ok(o),
            Err(e) => {
                if e.needs_new_connection() {
                    conn = None;
                }
                if !inner.is_current(id, epoch) {
                    if let Some(c) = conn.take() {
                        c.release();
                    }
                    return;
                }
                let moved = plan.data_from.is_some_and(|f| plan.progress.load(Ordering::Relaxed) > f);
                if reused && free_retry && !moved && e.needs_new_connection() {
                    free_retry = false;
                    inner.log(
                        LogLevel::Status,
                        &plan.source,
                        format!("Idle connection was closed ({e}), reconnecting"),
                    );
                    continue;
                }
                if e.is_retryable() && plan.attempts < plan.cfg.retries {
                    let delay = backoff(plan.cfg.retry_delay, plan.attempts);
                    plan.attempts += 1;
                    let text = format!(
                        "Retrying {} in {:.1} s (attempt {} of {}): {e}",
                        plan.name(),
                        delay.as_secs_f64(),
                        plan.attempts,
                        plan.cfg.retries
                    );
                    let attempts = plan.attempts;
                    let still = inner.with_state(|s, fx| {
                        let Some(j) = s.current(id, epoch) else { return false };
                        j.view.attempts = attempts;
                        j.view.error = Some(e.plain());
                        j.view.state = JobState::Connecting;
                        fx.changed = true;
                        true
                    });
                    if !still {
                        return;
                    }
                    inner.log(LogLevel::Transfer, &plan.source, text);
                    tokio::time::sleep(delay).await;
                    continue;
                }
                break Err(e);
            }
        }
    };
    if let Some(c) = conn.take() {
        c.release();
    }
    finalize(inner, id, epoch, &plan, result);
}

async fn connect(inner: &Arc<Inner>, id: JobId, epoch: u64, plan: &mut Plan, conn: &mut Option<Conn>) -> Result<()> {
    if conn.is_some() {
        return Ok(());
    }
    let c = pool::acquire(inner, &plan.site).await?;
    plan.source = c.source.clone();
    let source = plan.source.clone();
    let ok = inner.with_state(|s, _| match s.current(id, epoch) {
        Some(j) => {
            j.source = source;
            true
        }
        None => false,
    });
    if !ok {
        c.release();
        return Err(Error::Cancelled);
    }
    *conn = Some(c);
    Ok(())
}

fn finalize(inner: &Arc<Inner>, id: JobId, epoch: u64, plan: &Plan, result: Result<Outcome>) {
    let name = plan.name();
    let source = plan.source.clone();
    match result {
        Ok(Outcome::Waiting) => {}
        Ok(Outcome::Done(v)) => inner.with_state(|s, fx| {
            let Some(j) = s.current(id, epoch) else { return };
            j.view.verification = v;
            if let Some(sz) = plan.size {
                j.view.size = Some(sz);
            }
            s.finish(id, JobState::Done, None, fx);
            if let Some(j) = s.jobs.get(&id) {
                let moved = j.view.transferred.saturating_sub(j.view.resumed_from);
                let secs = match (j.data_started, j.data_done) {
                    (Some(a), Some(b)) => b.duration_since(a).as_secs_f64(),
                    _ => j
                        .view
                        .finished
                        .zip(j.view.started)
                        .and_then(|(f, st)| f.duration_since(st).ok())
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0),
                };
                let check_secs = j.data_done.map(|d| d.elapsed().as_secs_f64()).unwrap_or(0.0);
                let ver = match v {
                    Verification::NotChecked => "not verified".to_string(),
                    Verification::SizeOnly => "size verified".to_string(),
                    Verification::Checksum(k) => format!("{} verified in {check_secs:.2} s", k.label()),
                };
                fx.log(
                    LogLevel::Transfer,
                    &source,
                    format!(
                        "File transfer successful: {name}, {} in {secs:.2} s ({}/s), {ver}",
                        human_bytes(moved),
                        human_bytes(j.view.speed_bps as u64)
                    ),
                );
            }
        }),
        Ok(Outcome::Skipped(reason)) => inner.with_state(|s, fx| {
            if s.current(id, epoch).is_none() {
                return;
            }
            fx.log(LogLevel::Transfer, &source, format!("Skipped {name}: {reason}"));
            s.finish(id, JobState::Skipped, None, fx);
        }),
        Err(e) => inner.with_state(|s, fx| {
            if s.current(id, epoch).is_none() {
                return;
            }
            fx.log(LogLevel::Error, &source, format!("File transfer failed: {name}: {e}"));
            s.finish(id, JobState::Failed, Some(e.to_string()), fx);
        }),
    }
}

async fn source_info(inner: &Arc<Inner>, id: JobId, plan: &mut Plan, conn: &mut Conn) -> Result<()> {
    let before = plan.size;
    match plan.direction {
        Direction::Upload => {
            let m = tokio::fs::metadata(&plan.local).await.map_err(|e| io_err(e, &plan.local))?;
            if !m.is_file() {
                return Err(Error::Other(format!("{} is not a regular file", plan.local.display())));
            }
            plan.size = Some(m.len());
            plan.modified = mtime_secs(&m);
        }
        Direction::Download => {
            if plan.size.is_none() || plan.modified.is_none() || plan.attempts > 0 {
                let e = conn.backend().stat(&plan.remote).await?;
                if !e.is_file() {
                    return Err(Error::Other(format!("{} is not a regular file", plan.remote)));
                }
                plan.size = Some(e.size);
                if e.modified.is_some() {
                    plan.modified = e.modified;
                }
            }
        }
    }
    if plan.size != before
        && let Some(sz) = plan.size
    {
        inner.with_state(|s, fx| {
            s.set_size(id, sz);
            fx.changed = true;
        });
    }
    Ok(())
}

async fn attempt(inner: &Arc<Inner>, id: JobId, epoch: u64, plan: &mut Plan, conn: &mut Conn) -> Result<Outcome> {
    let caps = conn.backend().caps();
    source_info(inner, id, plan, conn).await?;
    let total = plan.size.unwrap_or(0);
    let flags = inner.with_state(|s, _| s.current(id, epoch).map(|j| (j.target_ours, j.resume_ok)));
    let Some((ours, resume_ok)) = flags else { return Err(Error::Cancelled) };
    match plan.direction {
        Direction::Upload => {
            if let Some(parent) = path::parent(&plan.remote) {
                pool::ensure_dir(inner, conn, &parent).await?;
            }
        }
        Direction::Download => {
            if let Some(parent) = plan.local.parent()
                && !parent.as_os_str().is_empty()
            {
                tokio::fs::create_dir_all(parent).await.map_err(|e| io_err(e, parent))?;
            }
        }
    }
    let offset = if ours {
        if resume_ok { resume_offset(plan, conn, &caps, total).await? } else { 0 }
    } else {
        match resolve_conflict(inner, id, epoch, plan, conn, &caps, total).await? {
            Resolved::Offset(o) => o,
            Resolved::Skip(r) => return Ok(Outcome::Skipped(r)),
            Resolved::Ask => return Ok(Outcome::Waiting),
        }
    };
    plan.progress.store(offset, Ordering::Relaxed);
    let (local, remote, attempts, source) =
        (plan.local.clone(), plan.remote.clone(), plan.attempts, plan.source.clone());
    let progress = plan.progress.clone();
    let started = inner.with_state(|s, fx| {
        let Some(j) = s.current(id, epoch) else { return false };
        j.target_ours = true;
        j.resume_ok = true;
        j.view.state = JobState::Running;
        j.view.resumed_from = offset;
        j.view.transferred = offset;
        j.view.attempts = attempts;
        j.view.error = None;
        j.view.local = local;
        j.view.remote = remote;
        j.source = source;
        j.live = Some(Live::new(progress, offset));
        let parent = j.view.parent;
        s.live.insert(id);
        if let Some(p) = parent {
            if let Some(d) = s.jobs.get_mut(&p).and_then(|p| p.dir.as_mut())
                && d.samples.is_empty()
            {
                d.samples.push_back((Instant::now(), d.moved.load(Ordering::Relaxed)));
            }
            s.live_dirs.insert(p);
        }
        fx.changed = true;
        fx.wake = true;
        true
    });
    if !started {
        return Err(Error::Cancelled);
    }
    let what = match plan.direction {
        Direction::Upload => {
            format!("Starting upload of {} to {} ({})", plan.local.display(), plan.remote, human_bytes(total))
        }
        Direction::Download => {
            format!("Starting download of {} to {} ({})", plan.remote, plan.local.display(), human_bytes(total))
        }
    };
    inner.log(LogLevel::Transfer, &plan.source, what);
    if offset > 0 {
        inner.log(LogLevel::Transfer, &plan.source, format!("Resuming {} at byte {offset} of {total}", plan.name()));
    }
    plan.data_from = Some(offset);
    inner.with_state(|s, _| {
        if let Some(j) = s.current(id, epoch) {
            j.data_started = Some(Instant::now());
            j.view.checking = None;
        }
    });
    transfer(inner, plan, conn, offset, total).await?;
    let checking = if plan.cfg.verify_checksums { caps.checksum } else { None };
    inner.with_state(|s, fx| {
        if let Some(j) = s.current(id, epoch) {
            j.data_done = Some(Instant::now());
            j.view.checking = checking;
            fx.changed = true;
        }
    });
    let v = match verify(plan, conn, &caps, total).await {
        Ok(v) => v,
        Err(e) => {
            if matches!(e, Error::ChecksumMismatch(_)) {
                inner.with_state(|s, _| {
                    if let Some(j) = s.current(id, epoch) {
                        j.resume_ok = false;
                    }
                });
                inner.log(LogLevel::Error, &plan.source, format!("Verification failed for {}: {e}", plan.name()));
            }
            return Err(e);
        }
    };
    keep_mtime(inner, plan, conn, &caps).await;
    Ok(Outcome::Done(v))
}

async fn resume_offset(plan: &Plan, conn: &mut Conn, caps: &Caps, total: u64) -> Result<u64> {
    let off = match plan.direction {
        Direction::Download => {
            if !caps.resume_download {
                return Ok(0);
            }
            match tokio::fs::metadata(&plan.local).await {
                Ok(m) if m.is_file() => m.len(),
                Ok(_) => 0,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
                Err(e) => return Err(io_err(e, &plan.local)),
            }
        }
        Direction::Upload => {
            if !caps.resume_upload {
                return Ok(0);
            }
            conn.backend().upload_resume_offset(&plan.remote, total).await?
        }
    };
    Ok(if off <= total { off } else { 0 })
}

async fn target_info(inner: &Arc<Inner>, plan: &Plan, conn: &mut Conn) -> Result<Option<TargetInfo>> {
    match plan.direction {
        Direction::Download => match tokio::fs::metadata(&plan.local).await {
            Ok(m) => Ok(Some(TargetInfo { size: m.len(), modified: mtime_secs(&m), is_dir: m.is_dir() })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(e, &plan.local)),
        },
        Direction::Upload => {
            if pool::claim_if_fresh(inner, conn, &plan.remote) {
                return Ok(None);
            }
            match conn.backend().stat(&plan.remote).await {
                Ok(e) => Ok(Some(TargetInfo { size: e.size, modified: e.modified, is_dir: e.is_dir() })),
                Err(e) if e.is_not_found() => Ok(None),
                Err(e) => Err(e),
            }
        }
    }
}

async fn exists(plan: &Plan, conn: &mut Conn, candidate: &str) -> Result<bool> {
    match plan.direction {
        Direction::Download => {
            let p = plan.local.with_file_name(candidate);
            Ok(tokio::fs::symlink_metadata(&p).await.is_ok())
        }
        Direction::Upload => {
            let parent = path::parent(&plan.remote).unwrap_or_else(|| "/".into());
            match conn.backend().stat(&path::join(&parent, candidate)).await {
                Ok(_) => Ok(true),
                Err(e) if e.is_not_found() => Ok(false),
                Err(e) => Err(e),
            }
        }
    }
}

fn target_name(plan: &Plan) -> String {
    match plan.direction {
        Direction::Download => plan.local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        Direction::Upload => path::file_name(&plan.remote).to_string(),
    }
}

fn set_target(plan: &mut Plan, name: &str) {
    match plan.direction {
        Direction::Download => {
            let p = PathBuf::from(name);
            plan.local = if p.is_absolute() { p } else { plan.local.with_file_name(name) };
        }
        Direction::Upload => {
            plan.remote = if name.starts_with('/') {
                path::normalize(name)
            } else {
                path::join(&path::parent(&plan.remote).unwrap_or_else(|| "/".into()), name)
            };
        }
    }
}

async fn resolve_conflict(
    inner: &Arc<Inner>,
    id: JobId,
    epoch: u64,
    plan: &mut Plan,
    conn: &mut Conn,
    caps: &Caps,
    total: u64,
) -> Result<Resolved> {
    for _ in 0..8 {
        let Some(t) = target_info(inner, plan, conn).await? else { return Ok(Resolved::Offset(0)) };
        if t.is_dir {
            return Err(Error::AlreadyExists(format!("{} is a directory", plan.target())));
        }
        let (action, rename_to) = match plan.decided.take() {
            Some(d) => d,
            None => {
                let own = plan.conflict;
                let a = inner.with_state(|s, _| match own {
                    Some(a) if a != ConflictAction::Ask => a,
                    _ => s.queue_policy.or(own).unwrap_or(s.config.default_conflict),
                });
                (a, None)
            }
        };
        let can_resume = match plan.direction {
            Direction::Download => caps.resume_download,
            Direction::Upload => caps.resume_upload,
        } && t.size < total;
        match action {
            ConflictAction::Ask => {
                let prompt = ConflictPrompt {
                    id: 0,
                    job: id,
                    direction: plan.direction,
                    source_path: plan.name(),
                    target_path: plan.target(),
                    source_size: Some(total),
                    source_modified: plan.modified,
                    target_size: t.size,
                    target_modified: t.modified,
                    resume_possible: can_resume,
                };
                let (local, remote) = (plan.local.clone(), plan.remote.clone());
                let ok = inner.with_state(|s, fx| {
                    let pid = s.next_prompt;
                    let Some(j) = s.current(id, epoch) else { return false };
                    let mut prompt = prompt;
                    prompt.id = pid;
                    j.prompt = Some(prompt);
                    j.view.state = JobState::WaitingForAnswer;
                    j.view.local = local;
                    j.view.remote = remote;
                    s.next_prompt += 1;
                    s.prompts.push_back((pid, id));
                    fx.changed = true;
                    true
                });
                if !ok {
                    return Err(Error::Cancelled);
                }
                inner.log(
                    LogLevel::Status,
                    &plan.source,
                    format!("Target exists, asking what to do: {}", plan.target()),
                );
                return Ok(Resolved::Ask);
            }
            ConflictAction::Rename => {
                let name = match rename_to {
                    Some(n) if !n.is_empty() => n,
                    _ => {
                        let base = target_name(plan);
                        let mut found = None;
                        for n in 1..10_000u32 {
                            let cand = conflict::numbered(&base, n);
                            if !exists(plan, conn, &cand).await? {
                                found = Some(cand);
                                break;
                            }
                        }
                        found.ok_or_else(|| Error::Other(format!("no free name for {}", plan.target())))?
                    }
                };
                let old = plan.target();
                set_target(plan, &name);
                inner.log(LogLevel::Transfer, &plan.source, format!("Renaming target {old} to {}", plan.target()));
                let (local, remote) = (plan.local.clone(), plan.remote.clone());
                inner.with_state(|s, fx| {
                    if let Some(j) = s.current(id, epoch) {
                        j.view.local = local;
                        j.view.remote = remote;
                        fx.changed = true;
                    }
                });
                continue;
            }
            _ => {}
        }
        return match conflict::decide(action, total, plan.modified, t.size, t.modified, can_resume) {
            Decision::Overwrite => Ok(Resolved::Offset(0)),
            Decision::Skip(r) => Ok(Resolved::Skip(r)),
            Decision::Resume(o) => {
                let off = match plan.direction {
                    Direction::Download => o,
                    Direction::Upload => conn.backend().upload_resume_offset(&plan.remote, total).await?,
                };
                Ok(Resolved::Offset(if off <= total { off } else { 0 }))
            }
        };
    }
    Err(Error::Other(format!("could not resolve the name conflict for {}", plan.target())))
}

async fn transfer(inner: &Arc<Inner>, plan: &Plan, conn: &mut Conn, offset: u64, total: u64) -> Result<u64> {
    let p = plan.progress.clone();
    let g = &inner.bytes_total;
    let dm = plan.dir_moved.clone();
    let mut cb = move |n: u64| {
        p.fetch_add(n, Ordering::Relaxed);
        g.fetch_add(n, Ordering::Relaxed);
        if let Some(d) = &dm {
            d.fetch_add(n, Ordering::Relaxed);
        }
    };
    match plan.direction {
        Direction::Download => {
            let local = &plan.local;
            let file = if offset > 0 {
                let mut f =
                    tokio::fs::OpenOptions::new().write(true).open(local).await.map_err(|e| io_err(e, local))?;
                f.set_len(offset).await.map_err(|e| io_err(e, local))?;
                f.seek(std::io::SeekFrom::Start(offset)).await.map_err(|e| io_err(e, local))?;
                f
            } else {
                tokio::fs::File::create(local).await.map_err(|e| io_err(e, local))?
            };
            let mut w = Throttled::metered(BufWriter::with_capacity(BUF, file), inner.download_limit.clone(), cb);
            let r = conn.backend().download(&plan.remote, offset, &mut w, &mut |_| {}).await;
            let flushed = w.flush().await;
            let n = r?;
            flushed.map_err(|e| io_err(e, local))?;
            let mut f = w.into_inner().into_inner();
            f.flush().await.map_err(|e| io_err(e, local))?;
            drop(f);
            Ok(n)
        }
        Direction::Upload => {
            let local = &plan.local;
            let mut f = tokio::fs::File::open(local).await.map_err(|e| io_err(e, local))?;
            if offset > 0 {
                f.seek(std::io::SeekFrom::Start(offset)).await.map_err(|e| io_err(e, local))?;
            }
            let r = BufReader::with_capacity(BUF, f).take(total.saturating_sub(offset));
            let mut r = Throttled::new(r, inner.upload_limit.clone());
            conn.backend().upload(&plan.remote, offset, total, &mut r, &mut cb).await
        }
    }
}

async fn verify(plan: &Plan, conn: &mut Conn, caps: &Caps, total: u64) -> Result<Verification> {
    let actual = match plan.direction {
        Direction::Download => tokio::fs::metadata(&plan.local).await.map_err(|e| io_err(e, &plan.local))?.len(),
        Direction::Upload => conn.backend().stat(&plan.remote).await?.size,
    };
    if actual != total {
        return Err(Error::ChecksumMismatch(format!("size of {} is {actual} bytes, expected {total}", plan.target())));
    }
    if !plan.cfg.verify_checksums || caps.checksum.is_none() {
        return Ok(Verification::SizeOnly);
    }
    match conn.backend().checksum(&plan.remote).await {
        Ok(Some(c)) => {
            let l = hash::hash_file(&plan.local, c.kind).await?;
            if l.matches(&c) {
                Ok(Verification::Checksum(c.kind))
            } else {
                Err(Error::ChecksumMismatch(format!(
                    "{} of {} differs: local {}, remote {}",
                    c.kind.label(),
                    plan.name(),
                    l.hex,
                    c.hex
                )))
            }
        }
        Ok(None) | Err(Error::Unsupported(_)) => Ok(Verification::SizeOnly),
        Err(e) => Err(e),
    }
}

async fn keep_mtime(inner: &Arc<Inner>, plan: &Plan, conn: &mut Conn, caps: &Caps) {
    if !plan.cfg.preserve_mtime {
        return;
    }
    let Some(m) = plan.modified else { return };
    match plan.direction {
        Direction::Download => {
            let p = plan.local.clone();
            let t = if m >= 0 {
                UNIX_EPOCH + Duration::from_secs(m as u64)
            } else {
                UNIX_EPOCH - Duration::from_secs(m.unsigned_abs())
            };
            let r =
                tokio::task::spawn_blocking(move || std::fs::OpenOptions::new().write(true).open(&p)?.set_modified(t))
                    .await;
            match r {
                Ok(Ok(())) => {}
                Ok(Err(e)) => inner.log(
                    LogLevel::Error,
                    &plan.source,
                    format!("Could not set modification time of {}: {e}", plan.local.display()),
                ),
                Err(e) => inner.log(LogLevel::Error, &plan.source, format!("Could not set modification time: {e}")),
            }
        }
        Direction::Upload => {
            if !caps.set_mtime {
                return;
            }
            match conn.backend().set_mtime(&plan.remote, m).await {
                Ok(()) | Err(Error::Unsupported(_)) => {}
                Err(e) => {
                    if e.needs_new_connection() {
                        conn.broken = true;
                    }
                    inner.log(
                        LogLevel::Error,
                        &plan.source,
                        format!("Could not set modification time of {}: {e}", plan.remote),
                    );
                }
            }
        }
    }
}
