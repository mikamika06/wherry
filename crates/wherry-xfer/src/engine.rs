use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::{Notify, watch};
use wherry_core::{ConnectCtx, Connector, Log, LogLevel, Site, path};

use crate::api::*;
use crate::limit::Limiter;
use crate::state::{Fx, NewJob, State};
use crate::{speed, tlog, worker};

type NotifyFn = Arc<dyn Fn() + Send + Sync>;

pub(crate) struct Inner {
    pub rt: tokio::runtime::Handle,
    pub connector: Arc<dyn Connector>,
    pub ctx: ConnectCtx,
    state: Mutex<State>,
    notify_fn: Mutex<Option<NotifyFn>>,
    idle_tx: watch::Sender<bool>,
    wake: Arc<Notify>,
    pub bytes_total: AtomicU64,
    pub download_limit: Arc<Limiter>,
    pub upload_limit: Arc<Limiter>,
    tlog: tlog::TransferLog,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.wake.notify_one();
    }
}

impl Inner {
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn with_state<R>(self: &Arc<Self>, f: impl FnOnce(&mut State, &mut Fx) -> R) -> R {
        let mut fx = Fx::default();
        let (r, flip) = {
            let mut s = self.lock();
            let r = f(&mut s, &mut fx);
            s.schedule(&mut fx);
            if fx.changed {
                s.version += 1;
            }
            let idle = s.active == 0;
            if !idle && *self.idle_tx.borrow() {
                self.idle_tx.send_replace(false);
            }
            (r, idle && !*self.idle_tx.borrow())
        };
        self.apply(fx);
        if flip {
            let s = self.lock();
            if s.active == 0 && !*self.idle_tx.borrow() {
                self.idle_tx.send_replace(true);
            }
        }
        r
    }

    pub(crate) fn is_current(self: &Arc<Self>, id: JobId, epoch: u64) -> bool {
        self.lock().current(id, epoch).is_some()
    }

    pub(crate) fn log(&self, level: LogLevel, source: &str, text: impl Into<String>) {
        self.ctx.log.push(level, source, text);
    }

    fn notify(&self) {
        let f = self.notify_fn.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(f) = f {
            f();
        }
    }

    fn apply(self: &Arc<Self>, fx: Fx) {
        for a in fx.aborts {
            a.abort();
        }
        for b in fx.close {
            let mut b = b;
            self.rt.spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(5), b.close()).await;
            });
        }
        for (level, source, text) in fx.logs {
            self.ctx.log.push(level, &source, text);
        }
        if let Some(p) = fx.tlog_path
            && let Err(e) = self.tlog.write(&p, &fx.tlog)
        {
            self.ctx.log.push(LogLevel::Error, "queue", format!("Could not write transfer log {}: {e}", p.display()));
        }
        if !fx.spawn.is_empty() {
            let mut handles = Vec::with_capacity(fx.spawn.len());
            for (id, epoch) in fx.spawn {
                let slot = worker::Slot::new(self.clone(), id, epoch);
                let h = self.rt.spawn(slot.run());
                handles.push((id, epoch, h.abort_handle()));
            }
            self.with_state(|s, fx2| {
                for (id, epoch, h) in handles {
                    match s.current(id, epoch) {
                        Some(j) => j.abort = Some(h),
                        None => fx2.aborts.push(h),
                    }
                }
            });
        }
        if fx.wake {
            self.wake.notify_one();
        }
        if fx.changed {
            self.notify();
        }
    }
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    pub fn new(
        rt: tokio::runtime::Handle,
        connector: Arc<dyn Connector>,
        ctx: ConnectCtx,
        config: EngineConfig,
    ) -> Engine {
        let (idle_tx, _) = watch::channel(true);
        let wake = Arc::new(Notify::new());
        let download_limit = Arc::new(Limiter::new(config.download_limit));
        let upload_limit = Arc::new(Limiter::new(config.upload_limit));
        let inner = Arc::new(Inner {
            rt: rt.clone(),
            connector,
            ctx,
            state: Mutex::new(State::new(config)),
            notify_fn: Mutex::new(None),
            idle_tx,
            wake: wake.clone(),
            bytes_total: AtomicU64::new(0),
            download_limit,
            upload_limit,
            tlog: tlog::TransferLog::default(),
        });
        rt.spawn(speed::ticker(Arc::downgrade(&inner), wake));
        Engine { inner }
    }

    pub fn set_notify(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *self.inner.notify_fn.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
    }

    pub fn enqueue(&self, req: TransferRequest) -> JobId {
        self.enqueue_many(vec![req])[0]
    }

    pub fn enqueue_many(&self, reqs: Vec<TransferRequest>) -> Vec<JobId> {
        self.inner.with_state(|s, fx| {
            let mut ids = Vec::with_capacity(reqs.len());
            let mut last: Option<(Arc<Site>, String)> = None;
            for r in reqs {
                let (site, site_name) = match &last {
                    Some((a, n)) if **a == r.site => (a.clone(), n.clone()),
                    _ => {
                        let n = r.site.display_name();
                        let a = Arc::new(r.site);
                        last = Some((a.clone(), n.clone()));
                        (a, n)
                    }
                };
                ids.push(s.add_job(NewJob {
                    site,
                    site_name,
                    direction: r.direction,
                    local: r.local,
                    remote: path::normalize(&r.remote),
                    is_dir: r.is_dir,
                    size: r.size,
                    modified: r.modified,
                    conflict: r.conflict,
                    parent: None,
                }));
            }
            fx.changed = true;
            fx.wake = true;
            ids
        })
    }

    pub fn snapshot(&self) -> QueueSnapshot {
        (*self.snapshot_shared()).clone()
    }

    pub fn snapshot_shared(&self) -> Arc<QueueSnapshot> {
        let mut s = self.inner.lock();
        if let Some(c) = &s.cache
            && c.version == s.version
        {
            return c.clone();
        }
        let snap = Arc::new(s.build_snapshot());
        let old = s.cache.replace(snap.clone());
        drop(s);
        drop(old);
        snap
    }

    pub fn set_snapshot_limit(&self, limit: usize) {
        self.inner.with_state(|s, fx| {
            s.snapshot_limit = limit.max(1);
            fx.changed = true;
        });
    }

    pub fn version(&self) -> u64 {
        self.inner.lock().version
    }

    pub fn take_finished(&self) -> Vec<JobView> {
        std::mem::take(&mut self.inner.lock().finished_unseen)
    }

    pub fn answer_conflict(&self, prompt_id: u64, answer: ConflictAnswer) {
        self.inner.with_state(|s, fx| {
            let Some(pos) = s.prompts.iter().position(|(p, _)| *p == prompt_id) else { return };
            let Some((_, jid)) = s.prompts.remove(pos) else { return };
            let mut requeue = vec![(jid, (answer.action, answer.rename_to.clone()))];
            if answer.apply_to_all && answer.action != ConflictAction::Ask {
                s.queue_policy = Some(answer.action);
                let mut keep = std::collections::VecDeque::new();
                while let Some((p, j)) = s.prompts.pop_front() {
                    if s.jobs.get(&j).is_some_and(|job| matches!(job.conflict, None | Some(ConflictAction::Ask))) {
                        requeue.push((j, (answer.action, None)));
                    } else {
                        keep.push_back((p, j));
                    }
                }
                s.prompts = keep;
            }
            for (j, decided) in requeue {
                if let Some(job) = s.jobs.get_mut(&j)
                    && job.view.state == JobState::WaitingForAnswer
                {
                    job.prompt = None;
                    job.decided = if decided.0 == ConflictAction::Ask { None } else { Some(decided) };
                    job.view.state = JobState::Queued;
                    s.pending.insert(j);
                }
            }
            fx.changed = true;
        });
    }

    pub fn cancel(&self, id: JobId) {
        self.inner.with_state(|s, fx| s.cancel(id, fx, false));
    }

    pub fn cancel_all(&self) {
        self.inner.with_state(|s, fx| {
            let ids: Vec<JobId> =
                s.jobs.iter().filter(|(_, j)| !j.view.state.is_finished()).map(|(id, _)| *id).collect();
            if !ids.is_empty() {
                fx.log(LogLevel::Transfer, "queue", format!("Cancelled all transfers ({} jobs)", ids.len()));
            }
            for id in ids {
                s.cancel(id, fx, true);
            }
            fx.changed = true;
        });
    }

    pub fn retry(&self, id: JobId) {
        self.inner.with_state(|s, fx| s.retry(id, fx));
    }

    pub fn retry_all_failed(&self) {
        self.inner.with_state(|s, fx| {
            let ids: Vec<JobId> = s
                .jobs
                .iter()
                .filter(|(_, j)| matches!(j.view.state, JobState::Failed | JobState::Cancelled))
                .map(|(id, _)| *id)
                .collect();
            for id in ids {
                s.retry(id, fx);
            }
        });
    }

    pub fn remove(&self, id: JobId) {
        self.inner.with_state(|s, fx| {
            if s.remove_finished(id) {
                fx.changed = true;
            }
        });
    }

    pub fn clear_failed(&self) {
        self.inner.with_state(|s, fx| {
            fx.changed = s.clear_where(|st| matches!(st, JobState::Failed | JobState::Cancelled));
        });
    }

    pub fn clear_successful(&self) {
        self.inner.with_state(|s, fx| {
            fx.changed = s.clear_where(|st| matches!(st, JobState::Done | JobState::Skipped));
        });
    }

    pub fn set_paused(&self, paused: bool) {
        self.inner.with_state(|s, fx| {
            s.paused = paused;
            fx.changed = true;
            fx.wake = true;
        });
    }

    pub fn is_paused(&self) -> bool {
        self.inner.lock().paused
    }

    pub fn set_parallel(&self, n: usize) {
        self.inner.with_state(|s, fx| {
            s.config.parallel = n.max(1);
            s.close_excess(fx);
            fx.changed = true;
        });
    }

    pub fn parallel(&self) -> usize {
        self.inner.lock().config.parallel
    }

    pub fn config(&self) -> EngineConfig {
        self.inner.lock().config.clone()
    }

    pub fn set_config(&self, config: EngineConfig) {
        self.inner.download_limit.set_rate(config.download_limit);
        self.inner.upload_limit.set_rate(config.upload_limit);
        self.inner.with_state(|s, fx| {
            s.config = config;
            s.config.parallel = s.config.parallel.max(1);
            s.close_excess(fx);
            fx.changed = true;
        });
    }

    pub fn set_idle_timeout(&self, timeout: Duration) {
        self.inner.with_state(|s, fx| {
            s.idle_timeout = timeout;
            fx.wake = true;
        });
    }

    pub fn open_connections(&self) -> usize {
        self.inner.lock().pools.values().map(|p| p.open).sum()
    }

    pub fn is_idle(&self) -> bool {
        self.inner.lock().active == 0
    }

    pub async fn wait_idle(&self) {
        let mut rx = self.inner.idle_tx.subscribe();
        loop {
            if *rx.borrow_and_update() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    pub fn log(&self) -> Log {
        self.inner.ctx.log.clone()
    }
}
