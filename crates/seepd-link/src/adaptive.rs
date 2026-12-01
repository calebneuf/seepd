//! Delay-based adaptive rate control, in the spirit of LEDBAT (RFC 6817).
//!
//! The idea: when someone else starts using the link, packets queue up at the
//! bottleneck (the dish) and round-trip time rises. So:
//!
//! - track the **base RTT** (the lowest recent RTT, i.e. an empty queue),
//! - estimate **queueing delay** = current RTT − base RTT,
//! - above the target delay, cut the rate multiplicatively (fast yield);
//! - below it, raise the rate additively, slower the closer we are to the
//!   target (gentle probing).
//!
//! Starlink specifics: RTT jumps briefly at satellite handovers. Using the
//! minimum of the last two samples filters single spikes, and the base RTT is
//! a minimum over a sliding window so a genuinely higher base (new route) is
//! adopted after the window passes.
//!
//! Pure logic: the caller supplies RTT samples and timestamps.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use seepd_core::Rate;

/// Fraction of the ceiling to start at.
const START_FRACTION: f64 = 0.5;
/// Never go below this fraction of the ceiling, so probing continues.
const FLOOR_FRACTION: f64 = 0.05;
/// Absolute floor in bits per second.
const FLOOR_BPS: f64 = 8_000.0;
/// Multiplicative decrease factor when over target.
const DECREASE: f64 = 0.7;
/// At most one decrease per this interval, so one burst of delay is not
/// punished several times.
const DECREASE_INTERVAL: Duration = Duration::from_secs(1);
/// Additive increase per sample at zero queueing delay, as a fraction of the
/// ceiling. 5% per 2 s probe means ~40 s from floor to ceiling.
const INCREASE_FRACTION: f64 = 0.05;
/// Base RTT window and bucket size.
const BASE_WINDOW: Duration = Duration::from_secs(5 * 60);
const BASE_BUCKET: Duration = Duration::from_secs(30);

/// Adaptive rate controller. Feed it RTT samples; it returns the rate to use.
#[derive(Debug, Clone)]
pub struct DelayController {
    target: Duration,
    rate_bps: Option<f64>,
    base: WindowedMin,
    recent: VecDeque<Duration>,
    last_decrease: Option<Instant>,
    queue_delay: Duration,
}

impl DelayController {
    /// Creates a controller that aims for at most `target` of added delay.
    #[must_use]
    pub fn new(target: Duration) -> Self {
        Self {
            target,
            rate_bps: None,
            base: WindowedMin::default(),
            recent: VecDeque::with_capacity(2),
            last_decrease: None,
            queue_delay: Duration::ZERO,
        }
    }

    /// Processes one RTT sample and returns the new rate, never above
    /// `ceiling`. A zero ceiling (paused) returns zero and keeps state.
    pub fn on_rtt(&mut self, rtt: Duration, ceiling: Rate, now: Instant) -> Rate {
        self.base.push(rtt, now);
        if self.recent.len() == 2 {
            self.recent.pop_front();
        }
        self.recent.push_back(rtt);

        if ceiling.0 == 0 {
            return Rate(0);
        }
        let ceiling_bps = ceiling.0 as f64;
        let floor = (ceiling_bps * FLOOR_FRACTION)
            .max(FLOOR_BPS)
            .min(ceiling_bps);
        let rate = self.rate_bps.get_or_insert(ceiling_bps * START_FRACTION);

        let current = self.recent.iter().min().copied().unwrap_or(rtt);
        let base = self.base.min().unwrap_or(rtt);
        self.queue_delay = current.saturating_sub(base);

        if self.queue_delay > self.target {
            let may_decrease = self
                .last_decrease
                .is_none_or(|at| now.saturating_duration_since(at) >= DECREASE_INTERVAL);
            if may_decrease {
                *rate *= DECREASE;
                self.last_decrease = Some(now);
            }
        } else {
            let headroom = 1.0 - self.queue_delay.as_secs_f64() / self.target.as_secs_f64();
            *rate += ceiling_bps * INCREASE_FRACTION * headroom;
        }
        *rate = rate.clamp(floor, ceiling_bps);
        Rate(*rate as u64)
    }

    /// The current rate under `ceiling`, without a new sample.
    #[must_use]
    pub fn rate(&self, ceiling: Rate) -> Rate {
        let ceiling_bps = ceiling.0 as f64;
        let rate = self.rate_bps.unwrap_or(ceiling_bps * START_FRACTION);
        Rate(rate.min(ceiling_bps) as u64)
    }

    /// Lowest RTT in the window: the estimate of an empty queue.
    #[must_use]
    pub fn base_rtt(&self) -> Option<Duration> {
        self.base.min()
    }

    /// Latest estimate of queueing delay.
    #[must_use]
    pub fn queue_delay(&self) -> Duration {
        self.queue_delay
    }
}

/// Minimum over a sliding time window, kept in coarse buckets.
#[derive(Debug, Clone, Default)]
struct WindowedMin {
    buckets: VecDeque<(Instant, Duration)>,
}

impl WindowedMin {
    fn push(&mut self, value: Duration, now: Instant) {
        match self.buckets.back_mut() {
            Some((start, min)) if now.saturating_duration_since(*start) < BASE_BUCKET => {
                *min = (*min).min(value);
            }
            _ => self.buckets.push_back((now, value)),
        }
        while self
            .buckets
            .front()
            .is_some_and(|(start, _)| now.saturating_duration_since(*start) > BASE_WINDOW)
        {
            self.buckets.pop_front();
        }
    }

    fn min(&self) -> Option<Duration> {
        self.buckets.iter().map(|(_, v)| *v).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: Duration = Duration::from_millis(100);
    const CEILING: Rate = Rate(400_000);
    const STEP: Duration = Duration::from_secs(2);

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    /// Feeds `n` samples of `rtt`, two seconds apart, returning the last rate.
    fn feed(c: &mut DelayController, now: &mut Instant, rtt: Duration, n: usize) -> Rate {
        let mut rate = Rate(0);
        for _ in 0..n {
            *now += STEP;
            rate = c.on_rtt(rtt, CEILING, *now);
        }
        rate
    }

    #[test]
    fn ramps_to_ceiling_on_quiet_link() {
        let mut c = DelayController::new(TARGET);
        let mut now = Instant::now();
        assert_eq!(
            c.on_rtt(ms(40), CEILING, now),
            Rate(220_000),
            "starts at half + one step"
        );
        assert_eq!(feed(&mut c, &mut now, ms(40), 20), CEILING);
        assert_eq!(c.base_rtt(), Some(ms(40)));
    }

    #[test]
    fn backs_off_fast_when_link_gets_busy() {
        let mut c = DelayController::new(TARGET);
        let mut now = Instant::now();
        feed(&mut c, &mut now, ms(40), 20);
        // Someone starts a video call: 250 ms of queueing. Within 10 s (the
        // first sample is absorbed by the spike filter) the rate is below a third.
        let after = feed(&mut c, &mut now, ms(290), 5);
        assert!(after.0 < CEILING.0 / 3, "still at {after:?}");
        assert_eq!(c.queue_delay(), ms(250));
    }

    #[test]
    fn single_spike_is_ignored() {
        let mut c = DelayController::new(TARGET);
        let mut now = Instant::now();
        feed(&mut c, &mut now, ms(40), 20);
        let spiked = feed(&mut c, &mut now, ms(400), 1);
        assert_eq!(spiked, CEILING, "one handover spike must not cut the rate");
    }

    #[test]
    fn recovers_after_congestion_clears() {
        let mut c = DelayController::new(TARGET);
        let mut now = Instant::now();
        feed(&mut c, &mut now, ms(40), 20);
        feed(&mut c, &mut now, ms(300), 10);
        assert_eq!(feed(&mut c, &mut now, ms(40), 25), CEILING);
    }

    #[test]
    fn never_below_floor_and_adopts_new_base() {
        let mut c = DelayController::new(TARGET);
        let mut now = Instant::now();
        feed(&mut c, &mut now, ms(40), 5);
        // Route change: base RTT is now 300 ms for good.
        let low = feed(&mut c, &mut now, ms(340), 30);
        assert_eq!(low, Rate(20_000), "5% floor");
        // After the 5-minute window the old 40 ms minimum ages out.
        let back = feed(&mut c, &mut now, ms(340), 200);
        assert_eq!(c.base_rtt(), Some(ms(340)));
        assert_eq!(back, CEILING);
    }

    #[test]
    fn zero_ceiling_means_paused() {
        let mut c = DelayController::new(TARGET);
        assert_eq!(c.on_rtt(ms(40), Rate(0), Instant::now()), Rate(0));
    }

    #[test]
    fn lower_ceiling_clamps_immediately() {
        let mut c = DelayController::new(TARGET);
        let mut now = Instant::now();
        feed(&mut c, &mut now, ms(40), 20);
        now += STEP;
        assert_eq!(c.on_rtt(ms(40), Rate(100_000), now), Rate(100_000));
    }
}
