use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep};

pub(crate) const BURST: Duration = Duration::from_millis(100);
pub(crate) const MAX_SLEEP: Duration = Duration::from_millis(250);
const MIN_GRANT: u64 = 1024;
const MAX_GRANT: u64 = 256 * 1024;

pub(crate) fn grant_size(rate: u64) -> u64 {
    (rate / 20).clamp(MIN_GRANT, MAX_GRANT)
}

pub(crate) struct Grant {
    pub bytes: usize,
    pub at: Instant,
    pub generation: u64,
}

#[derive(Default)]
pub(crate) struct Limiter {
    rate: AtomicU64,
    generation: AtomicU64,
    clock: Mutex<Option<Instant>>,
}

impl Limiter {
    pub fn new(rate: u64) -> Limiter {
        Limiter { rate: AtomicU64::new(rate), generation: AtomicU64::new(0), clock: Mutex::new(None) }
    }

    pub fn rate(&self) -> u64 {
        self.rate.load(Ordering::Relaxed)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn set_rate(&self, rate: u64) {
        let mut clock = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        if self.rate.load(Ordering::Relaxed) == rate {
            return;
        }
        *clock = None;
        self.rate.store(rate, Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn reserve(&self, want: usize) -> Option<Grant> {
        let mut clock = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 || want == 0 {
            return None;
        }
        let bytes = (want as u64).min(grant_size(rate));
        let now = Instant::now();
        let base = match *clock {
            Some(t) if t > now => t,
            _ => now,
        };
        let end = base + Duration::from_secs_f64(bytes as f64 / rate as f64);
        *clock = Some(end);
        let at = end.checked_sub(BURST).filter(|&t| t > now).unwrap_or(now);
        Some(Grant { bytes: bytes as usize, at, generation: self.generation.load(Ordering::Acquire) })
    }
}

pub(crate) struct Throttled<T, M = fn(u64)> {
    inner: T,
    limiter: Arc<Limiter>,
    meter: M,
    credit: usize,
    generation: u64,
    ready_at: Option<Instant>,
    sleep: Option<Pin<Box<Sleep>>>,
}

impl<T> Throttled<T> {
    pub fn new(inner: T, limiter: Arc<Limiter>) -> Throttled<T> {
        Throttled::metered(inner, limiter, |_| {})
    }
}

impl<T, M: FnMut(u64)> Throttled<T, M> {
    pub fn metered(inner: T, limiter: Arc<Limiter>, meter: M) -> Throttled<T, M> {
        Throttled { inner, limiter, meter, credit: 0, generation: 0, ready_at: None, sleep: None }
    }

    pub fn into_inner(self) -> T {
        self.inner
    }

    fn poll_grant(&mut self, cx: &mut Context<'_>, want: usize) -> Poll<Option<usize>> {
        loop {
            if self.credit > 0 {
                let Some(at) = self.ready_at else { return Poll::Ready(Some(self.credit)) };
                if self.limiter.generation() != self.generation {
                    self.credit = 0;
                    self.ready_at = None;
                    continue;
                }
                let now = Instant::now();
                if at <= now {
                    self.ready_at = None;
                    return Poll::Ready(Some(self.credit));
                }
                let wake = at.min(now + MAX_SLEEP);
                let sleep = self.sleep.get_or_insert_with(|| Box::pin(tokio::time::sleep_until(wake)));
                sleep.as_mut().reset(wake);
                ready!(sleep.as_mut().poll(cx));
                continue;
            }
            if self.limiter.rate() == 0 {
                return Poll::Ready(None);
            }
            let Some(g) = self.limiter.reserve(want) else { return Poll::Ready(None) };
            self.credit = g.bytes;
            self.generation = g.generation;
            self.ready_at = Some(g.at);
        }
    }

    fn used(&mut self, granted: Option<usize>, n: usize) {
        if granted.is_some() {
            self.credit = self.credit.saturating_sub(n);
        }
        if n > 0 {
            (self.meter)(n as u64);
        }
    }
}

impl<T: AsyncWrite + Unpin, M: FnMut(u64) + Unpin> AsyncWrite for Throttled<T, M> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if buf.is_empty() {
            return Pin::new(&mut this.inner).poll_write(cx, buf);
        }
        let granted = ready!(this.poll_grant(cx, buf.len()));
        let len = granted.map_or(buf.len(), |g| g.min(buf.len()));
        let n = ready!(Pin::new(&mut this.inner).poll_write(cx, &buf[..len]))?;
        this.used(granted, n);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

impl<T: AsyncRead + Unpin, M: FnMut(u64) + Unpin> AsyncRead for Throttled<T, M> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let room = buf.remaining();
        if room == 0 {
            return Pin::new(&mut this.inner).poll_read(cx, buf);
        }
        let granted = ready!(this.poll_grant(cx, room));
        let n = match granted {
            Some(g) if g < room => {
                let mut part = ReadBuf::new(buf.initialize_unfilled_to(g));
                ready!(Pin::new(&mut this.inner).poll_read(cx, &mut part))?;
                let n = part.filled().len();
                buf.advance(n);
                n
            }
            _ => {
                let before = buf.filled().len();
                ready!(Pin::new(&mut this.inner).poll_read(cx, buf))?;
                buf.filled().len() - before
            }
        };
        this.used(granted, n);
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;

    async fn write_all_timed(limiter: &Arc<Limiter>, bytes: usize, chunk: usize) -> Duration {
        let mut w = Throttled::new(tokio::io::sink(), limiter.clone());
        let data = vec![7u8; chunk];
        let start = Instant::now();
        let mut left = bytes;
        while left > 0 {
            let n = left.min(chunk);
            w.write_all(&data[..n]).await.unwrap();
            left -= n;
        }
        start.elapsed()
    }

    fn secs(d: Duration) -> f64 {
        d.as_secs_f64()
    }

    #[tokio::test(start_paused = true)]
    async fn writes_follow_the_rate() {
        let l = Arc::new(Limiter::new(MIB));
        let t = write_all_timed(&l, 5 * MIB as usize, 256 * 1024).await;
        assert!((secs(t) - (5.0 - BURST.as_secs_f64())).abs() < 0.06, "{t:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn reads_follow_the_rate() {
        let l = Arc::new(Limiter::new(256 * KIB));
        let src = vec![1u8; 3 * MIB as usize];
        let mut r = Throttled::new(&src[..], l);
        let start = Instant::now();
        let mut out = Vec::new();
        r.read_to_end(&mut out).await.unwrap();
        assert_eq!(out.len(), src.len());
        let t = secs(start.elapsed());
        assert!((t - (12.0 - BURST.as_secs_f64())).abs() < 0.06, "{t}");
    }

    #[tokio::test(start_paused = true)]
    async fn two_streams_share_the_rate_fairly() {
        let l = Arc::new(Limiter::new(MIB));
        let a = tokio::spawn({
            let l = l.clone();
            async move { write_all_timed(&l, 2 * MIB as usize, 64 * 1024).await }
        });
        let b = tokio::spawn({
            let l = l.clone();
            async move { write_all_timed(&l, 2 * MIB as usize, 64 * 1024).await }
        });
        let (ta, tb) = (secs(a.await.unwrap()), secs(b.await.unwrap()));
        assert!(ta > 3.75 && ta < 3.95, "{ta}");
        assert!(tb > 3.75 && tb < 3.95, "{tb}");
    }

    #[tokio::test(start_paused = true)]
    async fn grants_are_small_so_progress_is_smooth() {
        let l = Arc::new(Limiter::new(64 * KIB));
        let mut seen = Vec::new();
        {
            let mut w = Throttled::metered(tokio::io::sink(), l, |n| seen.push((Instant::now(), n)));
            w.write_all(&vec![0u8; 256 * 1024]).await.unwrap();
        }
        assert!(seen.iter().all(|&(_, n)| n <= 64 * 1024 / 20 + 1), "{:?}", &seen[..3]);
        let gaps: Vec<f64> = seen.windows(2).map(|w| secs(w[1].0 - w[0].0)).collect();
        assert!(gaps.iter().all(|&g| g < 0.06), "{gaps:?}");
        assert_eq!(seen.iter().map(|s| s.1).sum::<u64>(), 256 * 1024);
    }

    #[tokio::test(start_paused = true)]
    async fn unlimited_passes_whole_buffers() {
        let l = Arc::new(Limiter::new(0));
        let mut sizes = Vec::new();
        {
            let mut w = Throttled::metered(tokio::io::sink(), l, |n| sizes.push(n));
            let start = Instant::now();
            w.write_all(&vec![0u8; 8 * MIB as usize]).await.unwrap();
            assert_eq!(start.elapsed(), Duration::ZERO);
        }
        assert_eq!(sizes, vec![8 * MIB]);
    }

    #[tokio::test(start_paused = true)]
    async fn raising_the_limit_wakes_a_slow_stream() {
        let l = Arc::new(Limiter::new(KIB));
        let task = tokio::spawn({
            let l = l.clone();
            async move { write_all_timed(&l, 64 * KIB as usize, 64 * 1024).await }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        l.set_rate(0);
        let t = secs(task.await.unwrap());
        assert!(t <= 0.5 + MAX_SLEEP.as_secs_f64() + 0.01, "{t}");
    }

    #[tokio::test(start_paused = true)]
    async fn lowering_the_limit_takes_effect_at_once() {
        let l = Arc::new(Limiter::new(4 * MIB));
        let done = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn({
            let (l, done) = (l.clone(), done.clone());
            async move {
                let mut w = Throttled::metered(tokio::io::sink(), l, move |n| {
                    done.fetch_add(n, Ordering::Relaxed);
                });
                let data = vec![0u8; 64 * 1024];
                for _ in 0..1024 {
                    w.write_all(&data).await.unwrap();
                }
            }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        l.set_rate(MIB);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let a = done.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs(2)).await;
        let b = done.load(Ordering::Relaxed);
        let rate = (b - a) as f64 / 2.0;
        assert!((rate - MIB as f64).abs() < 0.03 * MIB as f64, "{rate}");
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn idle_time_gives_only_a_small_burst() {
        let l = Arc::new(Limiter::new(MIB));
        write_all_timed(&l, MIB as usize, 64 * 1024).await;
        tokio::time::sleep(Duration::from_secs(10)).await;
        let t = secs(write_all_timed(&l, MIB as usize, 64 * 1024).await);
        assert!(t > 0.85 && t < 0.95, "{t}");
    }

    #[test]
    fn grant_sizes() {
        assert_eq!(grant_size(1), MIN_GRANT);
        assert_eq!(grant_size(MIB), MIB / 20);
        assert_eq!(grant_size(100 * MIB), MAX_GRANT);
    }
}
