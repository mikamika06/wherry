use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use tokio::task::AbortHandle;
use wherry_core::{Backend, LogLevel, Protocol, Site};

use crate::api::*;
use crate::tlog;

pub(crate) type SiteKey = (Protocol, String, u16, String);

pub(crate) fn site_key(site: &Site) -> SiteKey {
    (site.protocol, site.host.to_ascii_lowercase(), site.effective_port(), site.user.clone())
}

pub(crate) struct Live {
    pub progress: Arc<AtomicU64>,
    pub samples: VecDeque<(Instant, u64)>,
    pub speed: f64,
}

impl Live {
    pub fn new(progress: Arc<AtomicU64>, at: u64) -> Live {
        let mut samples = VecDeque::new();
        samples.push_back((Instant::now(), at));
        Live { progress, samples, speed: 0.0 }
    }
}

#[derive(Default)]
pub(crate) struct DirAgg {
    pub scanned: bool,
    pub scan_error: Option<String>,
    pub scan_errors: u32,
    pub children: Vec<JobId>,
    pub total: u64,
    pub finished: u64,
    pub failed: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub moved: Arc<AtomicU64>,
    pub samples: VecDeque<(Instant, u64)>,
    pub speed: f64,
}

impl DirAgg {
    fn error(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(e) = &self.scan_error {
            parts.push(e.clone());
        }
        if self.scan_errors > 0 {
            parts.push(format!("{} entries could not be read", self.scan_errors));
        }
        if self.failed > 0 {
            parts.push(format!("{} of {} files failed", self.failed, self.total));
        }
        if parts.is_empty() { None } else { Some(parts.join("; ")) }
    }
}

pub(crate) struct Job {
    pub view: JobView,
    pub site: Arc<Site>,
    pub conflict: Option<ConflictAction>,
    pub modified: Option<i64>,
    pub epoch: u64,
    pub abort: Option<AbortHandle>,
    pub live: Option<Live>,
    pub decided: Option<(ConflictAction, Option<String>)>,
    pub target_ours: bool,
    pub resume_ok: bool,
    pub prompt: Option<ConflictPrompt>,
    pub dir: Option<DirAgg>,
    pub run_started: Option<Instant>,
    pub data_started: Option<Instant>,
    pub data_done: Option<Instant>,
    pub source: String,
}

pub(crate) struct NewJob {
    pub site: Arc<Site>,
    pub site_name: String,
    pub direction: Direction,
    pub local: PathBuf,
    pub remote: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<i64>,
    pub conflict: Option<ConflictAction>,
    pub parent: Option<JobId>,
}

impl Job {
    fn new(id: JobId, n: NewJob) -> Job {
        Job {
            view: JobView {
                id,
                parent: n.parent,
                site_name: n.site_name,
                direction: n.direction,
                local: n.local,
                remote: n.remote,
                is_dir: n.is_dir,
                size: if n.is_dir { None } else { n.size },
                transferred: 0,
                resumed_from: 0,
                state: JobState::Queued,
                speed_bps: 0.0,
                eta_secs: None,
                attempts: 0,
                error: None,
                verification: Verification::NotChecked,
                checking: None,
                started: None,
                finished: None,
            },
            site: n.site,
            conflict: n.conflict,
            modified: n.modified,
            epoch: 0,
            abort: None,
            live: None,
            decided: None,
            target_ours: false,
            resume_ok: false,
            prompt: None,
            dir: if n.is_dir { Some(DirAgg::default()) } else { None },
            run_started: None,
            data_started: None,
            data_done: None,
            source: "transfer".to_string(),
        }
    }

    pub fn name(&self) -> String {
        match self.view.direction {
            Direction::Upload => self.view.local.display().to_string(),
            Direction::Download => self.view.remote.clone(),
        }
    }
}

pub(crate) struct IdleConn {
    pub backend: Box<dyn Backend>,
    pub no: usize,
    pub since: Instant,
}

#[derive(Default)]
pub(crate) struct Pool {
    pub idle: Vec<IdleConn>,
    pub open: usize,
    pub numbers: BTreeSet<usize>,
    pub dirs: HashSet<String>,
    pub fresh: HashSet<String>,
    pub written: HashSet<String>,
    pub released: Arc<tokio::sync::Notify>,
}

impl Pool {
    pub fn take_number(&mut self) -> usize {
        let mut n = 1;
        while self.numbers.contains(&n) {
            n += 1;
        }
        self.numbers.insert(n);
        n
    }

    pub fn forget(&mut self, no: usize) {
        self.open = self.open.saturating_sub(1);
        self.numbers.remove(&no);
        self.released.notify_one();
    }
}

#[derive(Default)]
pub(crate) struct Fx {
    pub changed: bool,
    pub wake: bool,
    pub close: Vec<Box<dyn Backend>>,
    pub logs: Vec<(LogLevel, String, String)>,
    pub tlog: Vec<String>,
    pub tlog_path: Option<PathBuf>,
    pub aborts: Vec<AbortHandle>,
    pub spawn: Vec<(JobId, u64)>,
}

impl Fx {
    pub fn log(&mut self, level: LogLevel, source: &str, text: String) {
        self.logs.push((level, source.to_string(), text));
    }
}

pub(crate) struct State {
    pub config: EngineConfig,
    pub next_id: JobId,
    pub next_prompt: u64,
    pub version: u64,
    pub jobs: BTreeMap<JobId, Job>,
    pub pending: BTreeSet<JobId>,
    pub live: BTreeSet<JobId>,
    pub running: usize,
    pub active: usize,
    pub n_failed: usize,
    pub n_success: usize,
    pub paused: bool,
    pub prompts: VecDeque<(u64, JobId)>,
    pub queue_policy: Option<ConflictAction>,
    pub finished_unseen: Vec<JobView>,
    pub pools: HashMap<SiteKey, Pool>,
    pub cache: Option<Arc<QueueSnapshot>>,
    pub snapshot_limit: usize,
    pub total_speed: f64,
    pub total_samples: VecDeque<(Instant, u64)>,
    pub live_dirs: BTreeSet<JobId>,
    pub idle_timeout: Duration,
}

pub(crate) const DEFAULT_SNAPSHOT_LIMIT: usize = 1000;

pub(crate) fn is_success(s: JobState) -> bool {
    matches!(s, JobState::Done | JobState::Skipped)
}

impl State {
    pub fn new(mut config: EngineConfig) -> State {
        config.parallel = config.parallel.max(1);
        State {
            config,
            next_id: 1,
            next_prompt: 1,
            version: 0,
            jobs: BTreeMap::new(),
            pending: BTreeSet::new(),
            live: BTreeSet::new(),
            running: 0,
            active: 0,
            n_failed: 0,
            n_success: 0,
            paused: false,
            prompts: VecDeque::new(),
            queue_policy: None,
            finished_unseen: Vec::new(),
            pools: HashMap::new(),
            cache: None,
            snapshot_limit: DEFAULT_SNAPSHOT_LIMIT,
            total_speed: 0.0,
            total_samples: VecDeque::new(),
            live_dirs: BTreeSet::new(),
            idle_timeout: Duration::from_secs(30),
        }
    }

    pub fn current(&mut self, id: JobId, epoch: u64) -> Option<&mut Job> {
        self.jobs.get_mut(&id).filter(|j| j.epoch == epoch && !j.view.state.is_finished())
    }

    pub fn add_job(&mut self, n: NewJob) -> JobId {
        let id = self.next_id;
        self.next_id += 1;
        self.jobs.insert(id, Job::new(id, n));
        self.pending.insert(id);
        self.active += 1;
        id
    }

    pub fn add_children(&mut self, id: JobId, epoch: u64, files: Vec<crate::scan::Child>, fx: &mut Fx) -> bool {
        let Some(parent) = self.jobs.get(&id) else { return false };
        if parent.epoch != epoch || parent.view.state != JobState::Scanning {
            return false;
        }
        if files.is_empty() {
            return true;
        }
        let site = parent.site.clone();
        let site_name = parent.view.site_name.clone();
        let direction = parent.view.direction;
        let conflict = parent.conflict;
        let mut ids = Vec::with_capacity(files.len());
        let mut bytes = 0u64;
        for c in files {
            bytes += c.size;
            ids.push(self.add_job(NewJob {
                site: site.clone(),
                site_name: site_name.clone(),
                direction,
                local: c.local,
                remote: c.remote,
                is_dir: false,
                size: Some(c.size),
                modified: c.modified,
                conflict,
                parent: Some(id),
            }));
        }
        if let Some(d) = self.jobs.get_mut(&id).and_then(|j| j.dir.as_mut()) {
            d.total += ids.len() as u64;
            d.bytes_total += bytes;
            d.children.extend(ids);
        }
        fx.changed = true;
        true
    }

    pub fn set_size(&mut self, id: JobId, size: u64) {
        let Some(job) = self.jobs.get_mut(&id) else { return };
        let old = job.view.size.unwrap_or(0);
        job.view.size = Some(size);
        if let Some(pid) = job.view.parent
            && let Some(d) = self.jobs.get_mut(&pid).and_then(|j| j.dir.as_mut())
        {
            d.bytes_total = d.bytes_total + size - old.min(d.bytes_total);
        }
    }

    pub fn schedule(&mut self, fx: &mut Fx) {
        while !self.paused && self.running < self.config.parallel.max(1) {
            let Some(id) = self.pending.pop_first() else { break };
            let Some(job) = self.jobs.get_mut(&id) else { continue };
            if job.view.state != JobState::Queued {
                continue;
            }
            job.epoch += 1;
            job.view.state = if job.dir.is_some() { JobState::Scanning } else { JobState::Connecting };
            if job.view.started.is_none() {
                job.view.started = Some(SystemTime::now());
            }
            job.run_started = Some(Instant::now());
            job.data_started = None;
            job.data_done = None;
            self.running += 1;
            fx.spawn.push((id, job.epoch));
            fx.changed = true;
            fx.wake = true;
        }
    }

    pub fn finish(&mut self, id: JobId, state: JobState, error: Option<String>, fx: &mut Fx) {
        let log_path = self.config.transfer_log.clone();
        let Some(job) = self.jobs.get_mut(&id) else { return };
        if job.view.state.is_finished() {
            return;
        }
        if job.view.state == JobState::Queued {
            self.pending.remove(&id);
        }
        if let Some(p) = job.prompt.take() {
            self.prompts.retain(|(pid, _)| *pid != p.id);
        }
        if let Some(live) = job.live.take() {
            job.view.transferred = live.progress.load(Ordering::Relaxed);
            self.live.remove(&id);
        }
        job.abort = None;
        job.epoch += 1;
        job.view.state = state;
        job.view.error = error;
        job.view.finished = Some(SystemTime::now());
        job.view.eta_secs = None;
        if let Some(d) = &job.dir {
            job.view.size = Some(d.bytes_total);
            job.view.transferred = d.bytes_done;
        }
        let secs = match (job.data_started, job.data_done) {
            (Some(a), Some(b)) if job.dir.is_none() => b.duration_since(a).as_secs_f64(),
            _ => job.run_started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0),
        };
        let moved = if job.dir.is_some() {
            job.view.transferred
        } else {
            job.view.transferred.saturating_sub(job.view.resumed_from)
        };
        job.view.speed_bps = if secs > 0.0 && moved > 0 { moved as f64 / secs } else { 0.0 };
        self.active -= 1;
        if is_success(state) {
            self.n_success += 1;
        } else {
            self.n_failed += 1;
        }
        self.finished_unseen.push(job.view.clone());
        if job.dir.is_none()
            && let Some(p) = log_path
        {
            fx.tlog.push(tlog::line(&job.view, secs, moved));
            fx.tlog_path = Some(p);
        }
        let parent = job.view.parent;
        let size = job.view.size.unwrap_or(0);
        if let Some(pid) = parent {
            if let Some(d) = self.jobs.get_mut(&pid).and_then(|j| j.dir.as_mut()) {
                d.finished += 1;
                if is_success(state) {
                    d.bytes_done += size;
                } else {
                    d.failed += 1;
                }
            }
            self.check_dir(pid, fx);
        }
        if self.active == 0 {
            self.went_idle(fx);
        }
        fx.changed = true;
    }

    pub fn check_dir(&mut self, id: JobId, fx: &mut Fx) {
        let Some(job) = self.jobs.get(&id) else { return };
        if job.view.state != JobState::Running {
            return;
        }
        let Some(d) = &job.dir else { return };
        if !d.scanned || d.finished < d.total {
            return;
        }
        let err = d.error();
        let text = match &err {
            None => format!("Directory transfer finished: {} ({} files)", job.name(), d.total),
            Some(e) => format!("Directory transfer failed: {}: {e}", job.name()),
        };
        let level = if err.is_some() { LogLevel::Error } else { LogLevel::Transfer };
        fx.log(level, &job.source.clone(), text);
        let st = if err.is_some() { JobState::Failed } else { JobState::Done };
        self.finish(id, st, err, fx);
    }

    fn went_idle(&mut self, fx: &mut Fx) {
        for pool in self.pools.values_mut() {
            for ic in pool.idle.drain(..) {
                pool.open = pool.open.saturating_sub(1);
                pool.numbers.remove(&ic.no);
                fx.close.push(ic.backend);
            }
            pool.dirs.clear();
            pool.fresh.clear();
            pool.written.clear();
        }
        self.pools.retain(|_, p| p.open > 0);
        self.queue_policy = None;
        self.total_samples.clear();
        self.total_speed = 0.0;
        self.live_dirs.clear();
    }

    fn reactivate(&mut self, id: JobId, fx: &mut Fx) -> bool {
        let Some(job) = self.jobs.get_mut(&id) else { return false };
        let st = job.view.state;
        if !st.is_finished() {
            return false;
        }
        if is_success(st) {
            self.n_success = self.n_success.saturating_sub(1);
        } else {
            self.n_failed = self.n_failed.saturating_sub(1);
        }
        self.active += 1;
        job.view.error = None;
        job.view.finished = None;
        job.view.speed_bps = 0.0;
        job.view.eta_secs = None;
        job.view.attempts = 0;
        job.view.state = JobState::Running;
        let size = job.view.size.unwrap_or(0);
        let parent = job.view.parent;
        if let Some(pid) = parent {
            if let Some(d) = self.jobs.get_mut(&pid).and_then(|j| j.dir.as_mut()) {
                d.finished = d.finished.saturating_sub(1);
                if is_success(st) {
                    d.bytes_done = d.bytes_done.saturating_sub(size);
                } else {
                    d.failed = d.failed.saturating_sub(1);
                }
            }
            if self.jobs.get(&pid).is_some_and(|p| p.view.state.is_finished()) {
                self.reactivate(pid, fx);
            }
        }
        fx.changed = true;
        true
    }

    fn retry_file(&mut self, id: JobId, fx: &mut Fx) {
        if self.reactivate(id, fx)
            && let Some(job) = self.jobs.get_mut(&id)
        {
            job.view.state = JobState::Queued;
            self.pending.insert(id);
        }
    }

    pub fn retry(&mut self, id: JobId, fx: &mut Fx) {
        let Some(job) = self.jobs.get(&id) else { return };
        if !matches!(job.view.state, JobState::Failed | JobState::Cancelled) {
            return;
        }
        let Some(d) = &job.dir else {
            self.retry_file(id, fx);
            return;
        };
        let rescan = !d.scanned || d.scan_error.is_some() || d.scan_errors > 0;
        let children = d.children.clone();
        self.reactivate(id, fx);
        if let Some(job) = self.jobs.get_mut(&id) {
            if let Some(d) = job.dir.as_mut()
                && rescan
            {
                d.scanned = false;
                d.scan_error = None;
                d.scan_errors = 0;
            }
            job.view.state = if rescan { JobState::Queued } else { JobState::Running };
        }
        if rescan {
            self.pending.insert(id);
        }
        for c in children {
            if self.jobs.get(&c).is_some_and(|j| matches!(j.view.state, JobState::Failed | JobState::Cancelled)) {
                self.retry_file(c, fx);
            }
        }
        self.check_dir(id, fx);
    }

    pub fn cancel(&mut self, id: JobId, fx: &mut Fx, quiet: bool) {
        let Some(job) = self.jobs.get_mut(&id) else { return };
        if job.view.state.is_finished() {
            return;
        }
        if let Some(a) = job.abort.take() {
            fx.aborts.push(a);
        }
        let children = job.dir.as_ref().map(|d| d.children.clone()).unwrap_or_default();
        if !quiet {
            let text = format!("Cancelled {}", job.name());
            fx.log(LogLevel::Transfer, &job.source.clone(), text);
        }
        self.finish(id, JobState::Cancelled, None, fx);
        for c in children {
            self.cancel(c, fx, true);
        }
    }

    pub fn close_excess(&mut self, fx: &mut Fx) {
        let parallel = self.config.parallel.max(1);
        for pool in self.pools.values_mut() {
            while pool.open > parallel {
                let Some(ic) = pool.idle.pop() else { break };
                pool.forget(ic.no);
                fx.close.push(ic.backend);
            }
        }
    }

    pub fn remove_finished(&mut self, id: JobId) -> bool {
        let Some(job) = self.jobs.get(&id) else { return false };
        if !job.view.state.is_finished() {
            return false;
        }
        let st = job.view.state;
        let children = job.dir.as_ref().map(|d| d.children.clone()).unwrap_or_default();
        self.jobs.remove(&id);
        if is_success(st) {
            self.n_success = self.n_success.saturating_sub(1);
        } else {
            self.n_failed = self.n_failed.saturating_sub(1);
        }
        for c in children {
            if self.jobs.get(&c).is_some_and(|j| j.view.state.is_finished()) {
                self.remove_finished(c);
            }
        }
        true
    }

    pub fn clear_where(&mut self, pred: impl Fn(JobState) -> bool) -> bool {
        let before = self.jobs.len();
        self.jobs.retain(|_, j| !(j.view.state.is_finished() && pred(j.view.state)));
        self.n_success = 0;
        self.n_failed = 0;
        for j in self.jobs.values() {
            if j.view.state.is_finished() {
                if is_success(j.view.state) {
                    self.n_success += 1;
                } else {
                    self.n_failed += 1;
                }
            }
        }
        self.jobs.len() != before
    }

    fn view_of(&self, job: &Job, extra: &HashMap<JobId, u64>) -> JobView {
        let mut v = job.view.clone();
        if let Some(l) = &job.live {
            v.transferred = l.progress.load(Ordering::Relaxed);
            v.speed_bps = l.speed;
        }
        if let Some(d) = &job.dir
            && !v.state.is_finished()
        {
            let b = extra.get(&v.id).copied().unwrap_or(0);
            v.size = Some(d.bytes_total);
            v.transferred = d.bytes_done + b;
            v.speed_bps = d.speed;
        }
        if !v.state.is_finished() && v.speed_bps > 0.0 {
            v.eta_secs = v.size.map(|s| (s.saturating_sub(v.transferred) as f64 / v.speed_bps).ceil() as u64);
        }
        v
    }

    pub fn build_snapshot(&self) -> QueueSnapshot {
        let mut extra: HashMap<JobId, u64> = HashMap::new();
        for id in &self.live {
            if let Some(j) = self.jobs.get(id)
                && let (Some(pid), Some(l)) = (j.view.parent, &j.live)
            {
                *extra.entry(pid).or_insert(0) += l.progress.load(Ordering::Relaxed);
            }
        }
        let limit = self.snapshot_limit;
        let mut snap = QueueSnapshot {
            version: self.version,
            speed_bps: self.total_speed,
            queued_count: self.active,
            failed_count: self.n_failed,
            successful_count: self.n_success,
            running_count: self.running,
            ..Default::default()
        };
        for job in self.jobs.values() {
            let st = job.view.state;
            if is_success(st) {
                continue;
            } else if st.is_finished() {
                if snap.failed.len() < limit {
                    snap.failed.push(self.view_of(job, &extra));
                }
            } else {
                if job.dir.is_none() {
                    snap.total_bytes += job.view.size.unwrap_or(0);
                    snap.done_bytes += match &job.live {
                        Some(l) => l.progress.load(Ordering::Relaxed),
                        None => job.view.transferred,
                    };
                }
                if snap.queued.len() < limit {
                    snap.queued.push(self.view_of(job, &extra));
                }
            }
        }
        for job in self.jobs.values().rev() {
            if snap.successful.len() >= limit.min(self.n_success) {
                break;
            }
            if is_success(job.view.state) {
                snap.successful.push(self.view_of(job, &extra));
            }
        }
        snap.successful.reverse();
        snap.conflict = self.prompts.front().and_then(|(_, jid)| self.jobs.get(jid)).and_then(|j| j.prompt.clone());
        snap
    }
}
