use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::time::{Duration, Instant};

/// Shared token-bucket bandwidth limiter across all active download segments.
/// A limit of `0` means unlimited.
#[derive(Debug, Clone)]
pub struct BandwidthLimiter {
    limit_bps: Arc<AtomicU64>,
    bucket: Arc<Mutex<TokenBucket>>,
}

#[derive(Debug)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

impl BandwidthLimiter {
    pub fn new(limit_bps: Option<u64>) -> Self {
        let cap = limit_bps.unwrap_or(0);
        Self {
            limit_bps: Arc::new(AtomicU64::new(cap)),
            bucket: Arc::new(Mutex::new(TokenBucket {
                tokens: cap as f64,
                last_refill: Instant::now(),
            })),
        }
    }

    pub fn set_limit_bps(&self, limit_bps: Option<u64>) {
        self.limit_bps
            .store(limit_bps.unwrap_or(0), Ordering::Relaxed);
    }

    pub fn limit_bps(&self) -> Option<u64> {
        let v = self.limit_bps.load(Ordering::Relaxed);
        if v == 0 { None } else { Some(v) }
    }

    /// Consume `bytes` from the global token bucket, sleeping if the rate cap is exceeded.
    ///
    /// Each caller *reserves* its bytes up front, so the bucket can go into debt and every caller
    /// sleeps exactly long enough to pay its share back. The earlier version reset the bucket to
    /// zero whenever a caller came up short, which threw away tokens that other waiting
    /// connections had earned: with several connections the cap delivered ~1% of its rate.
    pub async fn acquire(&self, bytes: usize) {
        let limit = self.limit_bps.load(Ordering::Relaxed);
        if limit == 0 || bytes == 0 {
            return;
        }

        let wait = {
            let mut b = self.bucket.lock().await;
            let now = Instant::now();
            let rate = limit as f64;
            let elapsed = now.duration_since(b.last_refill).as_secs_f64();
            b.last_refill = now;
            // Allow at most one second of burst after an idle period
            b.tokens = (b.tokens + elapsed * rate).min(rate);
            b.tokens -= bytes as f64;
            if b.tokens >= 0.0 {
                return;
            }
            Duration::from_secs_f64(-b.tokens / rate)
        };

        // Sleep in short slices so lifting or changing the cap takes effect promptly.
        let deadline = Instant::now() + wait;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            tokio::time::sleep((deadline - now).min(Duration::from_millis(100))).await;
            if self.limit_bps.load(Ordering::Relaxed) != limit {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Many connections sharing one cap must together get (close to) the whole cap. Runs on the
    /// real clock: the starvation this guards against depends on real wake-up interleaving.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_callers_share_the_full_rate() {
        let rate: u64 = 512 * 1024;
        let limiter = BandwidthLimiter::new(Some(rate));
        limiter.acquire(rate as usize).await; // drain the initial one-second burst

        let granted = Arc::new(AtomicU64::new(0));
        let stop = Instant::now() + Duration::from_millis(1500);
        let mut handles = Vec::new();
        for _ in 0..8 {
            let (l, g) = (limiter.clone(), granted.clone());
            handles.push(tokio::spawn(async move {
                while Instant::now() < stop {
                    l.acquire(16 * 1024).await;
                    g.fetch_add(16 * 1024, Ordering::Relaxed);
                }
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        let got = granted.load(Ordering::Relaxed) as f64;
        let expected = rate as f64 * 1.5;
        assert!(
            got >= expected * 0.7 && got <= expected * 1.4,
            "8 connections got {:.0} KiB in 1.5 s at a {} KiB/s cap (expected ≈{:.0} KiB)",
            got / 1024.0,
            rate / 1024,
            expected / 1024.0
        );
    }

    #[tokio::test(start_paused = true)]
    async fn lifting_the_cap_releases_waiters_quickly() {
        let limiter = BandwidthLimiter::new(Some(1024));
        limiter.acquire(1024).await; // drain burst
        let l = limiter.clone();
        let waiter = tokio::spawn(async move { l.acquire(1024 * 1024).await }); // ~17 min of debt
        tokio::time::sleep(Duration::from_millis(50)).await;
        limiter.set_limit_bps(None);
        let start = Instant::now();
        waiter.await.unwrap();
        assert!(start.elapsed() <= Duration::from_millis(150));
    }
}
