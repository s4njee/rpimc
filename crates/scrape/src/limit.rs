//! Per-provider pacing: requests leave at most once per `gap`, and a
//! provider that says "slow down" (HTTP 429) is paused for a while.

use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;

pub struct RateLimit {
    gap: Duration,
    timing: Mutex<Timing>,
}

struct Timing {
    next: Instant,
    pause_until: Instant,
}

impl RateLimit {
    pub fn new(gap: Duration) -> Self {
        Self {
            gap,
            timing: Mutex::new(Timing {
                next: Instant::now(),
                pause_until: Instant::now(),
            }),
        }
    }

    /// Requests per second, for TMDB-style limits.
    pub fn per_second(n: u32) -> Self {
        Self::new(Duration::from_secs(1) / n.max(1))
    }

    /// Waits for this request's slot.
    pub async fn wait(&self) {
        loop {
            let mut timing = self.timing.lock().await;
            let now = Instant::now();
            let slot = timing.next.max(timing.pause_until);
            if slot <= now {
                timing.next = now + self.gap;
                return;
            }
            drop(timing);
            tokio::time::sleep_until(slot).await;
        }
    }

    /// Holds every request back for `d`, e.g. a Retry-After.
    pub async fn pause(&self, d: Duration) {
        let mut timing = self.timing.lock().await;
        if let Some(until) = Instant::now().checked_add(d) {
            timing.pause_until = timing.pause_until.max(until);
        }
    }

    pub async fn is_paused(&self) -> bool {
        self.timing.lock().await.pause_until > Instant::now()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn spaces_requests() {
        let limit = RateLimit::new(Duration::from_millis(100));
        let t0 = Instant::now();
        for _ in 0..4 {
            limit.wait().await;
        }
        assert_eq!(t0.elapsed(), Duration::from_millis(300));
    }

    #[tokio::test(start_paused = true)]
    async fn pause_holds_requests_back() {
        let limit = RateLimit::per_second(10);
        limit.wait().await;
        limit.pause(Duration::from_secs(5)).await;
        let t0 = Instant::now();
        limit.wait().await;
        assert!(t0.elapsed() >= Duration::from_secs(5) - Duration::from_millis(1));
    }
}
