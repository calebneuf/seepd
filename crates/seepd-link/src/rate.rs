//! Token-bucket rate limiting: the hard cap layer of the rate controller.
//!
//! The bucket is pure logic. Callers pass the current time in, which keeps it
//! deterministic and easy to test; async code turns the returned wait into a
//! sleep.

use std::time::{Duration, Instant};

use seepd_core::{ByteSize, Rate};

/// Limits throughput to a fixed rate while allowing short bursts.
///
/// Reservations may push the bucket into debt; the debt is repaid before
/// later reservations go through, so the long-run average never exceeds the
/// configured rate.
#[derive(Debug, Clone)]
pub struct TokenBucket {
    bytes_per_sec: f64,
    capacity: f64,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    /// Creates a full bucket that refills at `rate` and holds at most `burst`.
    #[must_use]
    pub fn new(rate: Rate, burst: ByteSize, now: Instant) -> Self {
        let capacity = burst.0 as f64;
        Self {
            bytes_per_sec: rate.bytes_per_sec(),
            capacity,
            tokens: capacity,
            last: now,
        }
    }

    /// Changes the refill rate, keeping the current balance.
    pub fn set_rate(&mut self, rate: Rate, now: Instant) {
        self.refill(now);
        self.bytes_per_sec = rate.bytes_per_sec();
    }

    /// Reserves `bytes` and returns how long the caller must wait before
    /// sending them. A zero rate means "paused" and returns [`Duration::MAX`]
    /// without reserving anything.
    pub fn reserve(&mut self, bytes: u64, now: Instant) -> Duration {
        self.refill(now);
        if self.bytes_per_sec <= 0.0 {
            return Duration::MAX;
        }
        self.tokens -= bytes as f64;
        if self.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-self.tokens / self.bytes_per_sec)
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.bytes_per_sec).min(self.capacity);
        self.last = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KB: u64 = 1_000;

    fn bucket(now: Instant) -> TokenBucket {
        // 80 kbps = 10 kB/s, burst 10 kB.
        TokenBucket::new(Rate(80_000), ByteSize(10 * KB), now)
    }

    fn approx(d: Duration, secs: f64) -> bool {
        (d.as_secs_f64() - secs).abs() < 1e-6
    }

    #[test]
    fn burst_is_free_then_waits() {
        let t0 = Instant::now();
        let mut b = bucket(t0);
        assert_eq!(b.reserve(10 * KB, t0), Duration::ZERO);
        assert!(approx(b.reserve(5 * KB, t0), 0.5));
    }

    #[test]
    fn refills_over_time_up_to_capacity() {
        let t0 = Instant::now();
        let mut b = bucket(t0);
        b.reserve(10 * KB, t0);
        // An hour idle refills only to capacity, not beyond.
        let later = t0 + Duration::from_secs(3600);
        assert_eq!(b.reserve(10 * KB, later), Duration::ZERO);
        assert!(approx(b.reserve(10 * KB, later), 1.0));
    }

    #[test]
    fn long_run_average_matches_rate() {
        let t0 = Instant::now();
        let mut b = bucket(t0);
        let mut now = t0;
        let mut sent = 0;
        // Send 1 kB chunks as fast as the bucket allows for 100 simulated seconds.
        while now < t0 + Duration::from_secs(100) {
            now += b.reserve(KB, now);
            sent += KB;
        }
        let expected = 10 * KB * 100 + 10 * KB; // rate * time + initial burst
        assert!(
            sent.abs_diff(expected) <= KB,
            "sent {sent}, expected ~{expected}"
        );
    }

    #[test]
    fn zero_rate_pauses() {
        let t0 = Instant::now();
        let mut b = bucket(t0);
        b.set_rate(Rate(0), t0);
        assert_eq!(b.reserve(1, t0), Duration::MAX);
    }
}
