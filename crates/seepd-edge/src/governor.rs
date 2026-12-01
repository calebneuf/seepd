//! The governor decides how fast the hub may send, every few seconds.
//!
//! Effective rate = 0 if paused, else the schedule's cap for the current
//! local time, lowered further by the adaptive controller when the link is
//! busy. Changes are sent to the hub (`SetRate`), which paces its sends.
//!
//! It also publishes live link stats to the database for `seepd edge status`.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use iroh::endpoint::Connection;
use seepd_core::config::EdgeConfig;
use seepd_core::schedule::ceiling_at;
use seepd_core::{Rate, TimeOfDay};
use seepd_link::DelayController;
use seepd_link::proto::{self, Request};

use crate::{Edge, KEY_LINK_STATS, LinkStats, set_state};

/// Only resend the rate when it moves by more than this fraction.
const RESEND_THRESHOLD: f64 = 0.05;
/// Smoothing for the throughput estimate (weight of the newest sample).
const THROUGHPUT_ALPHA: f64 = 0.3;

/// Rate state that survives reconnects.
pub(crate) struct Governor {
    controller: DelayController,
    /// Rate last acknowledged by the hub in the current session.
    sent: Option<Rate>,
    last_bytes: u64,
    last_tick: Instant,
    throughput_bps: f64,
    last_rtt: Option<Duration>,
}

impl Governor {
    pub(crate) fn new(config: &EdgeConfig) -> Self {
        Self {
            controller: DelayController::new(config.adaptive.target_delay.0),
            sent: None,
            last_bytes: 0,
            last_tick: Instant::now(),
            throughput_bps: 0.0,
            last_rtt: None,
        }
    }

    /// Call at the start of every session: the hub forgets nothing, but a new
    /// connection must be told the current rate.
    pub(crate) fn reset_session(&mut self) {
        self.sent = None;
    }

    /// One governing step: decide the rate, tell the hub if it changed, and
    /// publish stats.
    pub(crate) async fn tick(&mut self, edge: &Edge, control: &Connection) -> Result<()> {
        let config = &edge.config.edge;
        let paused_until = edge.paused_until()?;
        let now_unix = unix_now();
        let paused = paused_until.is_some_and(|until| until > now_unix);
        let ceiling = if paused {
            Rate(0)
        } else {
            ceiling_at(&config.schedule, config.max_rate, local_time_of_day())
        };

        let busy = edge.busy.load(Ordering::Relaxed);
        // Probe only while transferring: an idle link needs no yielding and
        // the feed long-poll already notices outages. While transferring the
        // probe doubles as a heartbeat; a stalled blob stream would otherwise
        // only fail at QUIC's idle timeout.
        let rtt = if busy && ceiling.0 > 0 {
            let started = Instant::now();
            proto::call(control, &Request::Ping).await?;
            let rtt = started.elapsed();
            self.last_rtt = Some(rtt);
            Some(rtt)
        } else {
            None
        };
        let rate = match rtt {
            _ if !config.adaptive.enabled || ceiling.0 == 0 => ceiling,
            Some(rtt) => self.controller.on_rtt(rtt, ceiling, Instant::now()),
            None => self.controller.rate(ceiling),
        };

        if needs_resend(self.sent, rate) {
            proto::call(control, &Request::SetRate { rate }).await?;
            tracing::debug!(%rate, %ceiling, paused, "rate sent to hub");
            self.sent = Some(rate);
        }

        self.update_throughput(edge.received.load(Ordering::Relaxed));
        let stats = LinkStats {
            state: if paused {
                "paused"
            } else if busy {
                "seeping"
            } else {
                "idle"
            }
            .to_owned(),
            rate_bps: rate.0,
            ceiling_bps: ceiling.0,
            throughput_bps: self.throughput_bps as u64,
            rtt_ms: self.last_rtt.map(|d| d.as_millis() as u64),
            base_rtt_ms: self.controller.base_rtt().map(|d| d.as_millis() as u64),
            updated_at: now_unix,
            error: None,
        };
        set_state(&edge.db(), KEY_LINK_STATS, &serde_json::to_string(&stats)?)?;
        Ok(())
    }

    fn update_throughput(&mut self, total_bytes: u64) {
        let now = Instant::now();
        let secs = now.duration_since(self.last_tick).as_secs_f64();
        if secs > 0.0 {
            let bps = total_bytes.saturating_sub(self.last_bytes) as f64 * 8.0 / secs;
            self.throughput_bps =
                THROUGHPUT_ALPHA * bps + (1.0 - THROUGHPUT_ALPHA) * self.throughput_bps;
        }
        self.last_bytes = total_bytes;
        self.last_tick = now;
    }
}

fn needs_resend(sent: Option<Rate>, rate: Rate) -> bool {
    match sent {
        None => true,
        Some(prev) if prev.0 == 0 || rate.0 == 0 => prev != rate,
        Some(prev) => {
            let change = (rate.0 as f64 - prev.0 as f64).abs() / prev.0 as f64;
            change > RESEND_THRESHOLD
        }
    }
}

fn local_time_of_day() -> TimeOfDay {
    let now = jiff::ZonedDateTime::now();
    let hour = u8::try_from(now.hour()).unwrap_or(0);
    let minute = u8::try_from(now.minute()).unwrap_or(0);
    TimeOfDay::new(hour, minute).unwrap_or(TimeOfDay::MIDNIGHT)
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resend_only_on_meaningful_change() {
        assert!(needs_resend(None, Rate(100)));
        assert!(!needs_resend(Some(Rate(100_000)), Rate(103_000)));
        assert!(needs_resend(Some(Rate(100_000)), Rate(110_000)));
        assert!(
            needs_resend(Some(Rate(100_000)), Rate(0)),
            "pause is always sent"
        );
        assert!(
            needs_resend(Some(Rate(0)), Rate(100_000)),
            "resume is always sent"
        );
        assert!(!needs_resend(Some(Rate(0)), Rate(0)));
    }
}
