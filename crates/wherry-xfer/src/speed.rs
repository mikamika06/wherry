use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::api::JobId;
use crate::engine::Inner;

const TICK: Duration = Duration::from_millis(100);
const WINDOW: Duration = Duration::from_secs(2);

pub(crate) fn sample(q: &mut VecDeque<(Instant, u64)>, now: Instant, bytes: u64) -> f64 {
    if q.back().is_some_and(|&(t, b)| now.duration_since(t) >= WINDOW || bytes < b) {
        q.clear();
    }
    q.push_back((now, bytes));
    while q.len() > 2 && now.duration_since(q[1].0) >= WINDOW {
        q.pop_front();
    }
    let (t0, b0) = q[0];
    let dt = now.duration_since(t0).as_secs_f64();
    if dt <= 0.0 { 0.0 } else { bytes.saturating_sub(b0) as f64 / dt }
}

pub(crate) async fn ticker(weak: Weak<Inner>, wake: Arc<Notify>) {
    loop {
        let busy = match weak.upgrade() {
            Some(inner) => tick(&inner),
            None => return,
        };
        if busy {
            tokio::time::sleep(TICK).await;
        } else {
            wake.notified().await;
        }
    }
}

fn tick(inner: &Arc<Inner>) -> bool {
    let total_now = inner.bytes_total.load(Ordering::Relaxed);
    inner.with_state(|s, fx| {
        let now = Instant::now();
        let mut changed = false;
        let ids: Vec<JobId> = s.live.iter().copied().collect();
        for id in ids {
            if let Some(live) = s.jobs.get_mut(&id).and_then(|j| j.live.as_mut()) {
                let b = live.progress.load(Ordering::Relaxed);
                let last = live.samples.back().map(|x| x.1);
                let speed = sample(&mut live.samples, now, b);
                if last != Some(b) || (live.speed - speed).abs() > 0.5 {
                    changed = true;
                }
                live.speed = speed;
            }
        }
        let dirs: Vec<JobId> = s.live_dirs.iter().copied().collect();
        for id in dirs {
            let d = s.jobs.get_mut(&id).filter(|j| !j.view.state.is_finished()).and_then(|j| j.dir.as_mut());
            let Some(d) = d else {
                s.live_dirs.remove(&id);
                continue;
            };
            let speed = sample(&mut d.samples, now, d.moved.load(Ordering::Relaxed));
            if (d.speed - speed).abs() > 0.5 {
                changed = true;
            }
            d.speed = speed;
        }
        let prev = s.total_speed;
        s.total_speed = sample(&mut s.total_samples, now, total_now);
        if (prev - s.total_speed).abs() > 0.5 {
            changed = true;
        }
        let timeout = s.idle_timeout;
        for pool in s.pools.values_mut() {
            let mut i = 0;
            while i < pool.idle.len() {
                if now.duration_since(pool.idle[i].since) >= timeout {
                    let ic = pool.idle.swap_remove(i);
                    pool.forget(ic.no);
                    fx.close.push(ic.backend);
                } else {
                    i += 1;
                }
            }
        }
        if changed {
            fx.changed = true;
        }
        s.active > 0 || s.pools.values().any(|p| !p.idle.is_empty()) || s.total_speed > 0.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_gap_does_not_dilute_the_speed() {
        let mut q = VecDeque::new();
        let t0 = Instant::now();
        sample(&mut q, t0, 1000);
        let t1 = t0 + Duration::from_secs(60);
        assert_eq!(sample(&mut q, t1, 1000), 0.0);
        let mut last = 0.0;
        for i in 1..=10u64 {
            last = sample(&mut q, t1 + TICK * i as u32, 1000 + i * 50_000_000);
        }
        assert!((last - 500_000_000.0).abs() < 1.0, "{last}");
    }

    #[test]
    fn steady_rate_inside_the_window() {
        let mut q = VecDeque::new();
        let t0 = Instant::now();
        let mut last = 0.0;
        for i in 0..50u64 {
            last = sample(&mut q, t0 + TICK * i as u32, i * 1_000_000);
        }
        assert!((last - 10_000_000.0).abs() < 1.0, "{last}");
    }
}
