use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;

#[derive(Default)]
pub struct PromptClock {
    state: Mutex<(Duration, Option<Instant>)>,
}

impl PromptClock {
    pub async fn pause<F: Future>(&self, fut: F) -> F::Output {
        self.state.lock().unwrap().1 = Some(Instant::now());
        let out = fut.await;
        let mut g = self.state.lock().unwrap();
        if let Some(start) = g.1.take() {
            g.0 += start.elapsed();
        }
        out
    }

    fn paused(&self) -> (Duration, bool) {
        let g = self.state.lock().unwrap();
        let ongoing = g.1.map(|s| s.elapsed()).unwrap_or_default();
        (g.0 + ongoing, g.1.is_some())
    }

    pub async fn deadline<F: Future>(&self, limit: Duration, fut: F) -> Option<F::Output> {
        let start = Instant::now();
        tokio::pin!(fut);
        loop {
            let (paused, _) = self.paused();
            let deadline = start + limit + paused;
            tokio::select! {
                out = &mut fut => return Some(out),
                _ = tokio::time::sleep_until(deadline) => {
                    let (paused, prompting) = self.paused();
                    if !prompting && Instant::now() >= start + limit + paused {
                        return None;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn prompts_do_not_count_against_the_deadline() {
        let clock = PromptClock::default();
        let out = clock
            .deadline(Duration::from_secs(5), async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                clock.pause(tokio::time::sleep(Duration::from_secs(60))).await;
                tokio::time::sleep(Duration::from_secs(1)).await;
                7
            })
            .await;
        assert_eq!(out, Some(7));
        let clock = PromptClock::default();
        let out = clock.deadline(Duration::from_secs(5), tokio::time::sleep(Duration::from_secs(6))).await;
        assert_eq!(out, None);
    }
}
