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
    pub async fn acquire(&self, bytes: usize) {
        let limit = self.limit_bps.load(Ordering::Relaxed);
        if limit == 0 || bytes == 0 {
            return;
        }

        loop {
            let wait_dur = {
                let mut b = self.bucket.lock().await;
                let now = Instant::now();
                let elapsed = now.duration_since(b.last_refill).as_secs_f64();
                b.last_refill = now;

                let rate = limit as f64;
                b.tokens = (b.tokens + elapsed * rate).min(rate);

                let needed = bytes as f64;
                if b.tokens >= needed {
                    b.tokens -= needed;
                    return;
                } else {
                    let deficit = needed - b.tokens;
                    b.tokens = 0.0;
                    Duration::from_secs_f64((deficit / rate).min(0.25))
                }
            };

            tokio::time::sleep(wait_dur).await;
            if self.limit_bps.load(Ordering::Relaxed) == 0 {
                return;
            }
        }
    }
}
