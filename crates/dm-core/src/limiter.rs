use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::time::Instant;

/// A bandwidth cap that any number of connections can share. Each caller
/// reserves the next free time slot, so the total stays at the configured rate
/// however many downloads are running.
#[derive(Debug, Default)]
pub struct RateLimiter {
    /// Bytes per second; 0 means unlimited.
    rate: AtomicU64,
    next_free: Mutex<Option<Instant>>,
}

impl RateLimiter {
    pub fn new(bytes_per_sec: u64) -> Self {
        Self {
            rate: AtomicU64::new(bytes_per_sec),
            next_free: Mutex::new(None),
        }
    }

    pub fn rate(&self) -> u64 {
        self.rate.load(Ordering::Relaxed)
    }

    /// Takes effect immediately, including for transfers already running.
    pub fn set_rate(&self, bytes_per_sec: u64) {
        self.rate.store(bytes_per_sec, Ordering::Relaxed);
        // Slots reserved at the old rate would otherwise delay the new one.
        *self.next_free.lock().unwrap() = None;
    }

    /// Waits until `bytes` more bytes fit in the budget.
    pub async fn acquire(&self, bytes: u64) {
        let rate = self.rate();
        if rate == 0 {
            return;
        }
        let wait = {
            let mut next_free = self.next_free.lock().unwrap();
            let now = Instant::now();
            let start = next_free.map_or(now, |t| t.max(now));
            *next_free = Some(start + Duration::from_secs_f64(bytes as f64 / rate as f64));
            start - now
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn caps_the_rate() {
        let limiter = RateLimiter::new(1_000_000);
        let started = Instant::now();
        for _ in 0..4 {
            limiter.acquire(100_000).await;
        }
        // The first slot is free, the three others cost 0.1 s each.
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(290), "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(1500), "{elapsed:?}");
    }

    #[tokio::test]
    async fn zero_means_unlimited() {
        let limiter = RateLimiter::new(0);
        let started = Instant::now();
        limiter.acquire(u64::MAX).await;
        assert!(started.elapsed() < Duration::from_millis(100));
    }
}
