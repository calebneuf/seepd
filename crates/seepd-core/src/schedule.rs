//! Time-of-day schedules for the seep rate.
//!
//! Each rule covers a daily window in local time, e.g. full speed overnight.
//! The first matching rule wins; outside every rule the edge's `max_rate`
//! applies. A rule with rate `0bps` pauses seeping during its window.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::units::Rate;

/// A wall-clock time of day, `HH:MM`, stored as minutes since midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TimeOfDay(u16);

impl TimeOfDay {
    /// 00:00.
    pub const MIDNIGHT: Self = Self(0);

    /// Minutes in a day.
    pub const DAY: u16 = 24 * 60;

    /// Builds a time from hours (0-23) and minutes (0-59).
    #[must_use]
    pub const fn new(hour: u8, minute: u8) -> Option<Self> {
        if hour < 24 && minute < 60 {
            Some(Self(hour as u16 * 60 + minute as u16))
        } else {
            None
        }
    }

    /// Minutes since midnight.
    #[must_use]
    pub const fn minutes(self) -> u16 {
        self.0
    }
}

/// Error for a malformed `HH:MM` time.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid time of day {0:?}, expected HH:MM (24-hour)")]
pub struct ParseTimeError(String);

impl FromStr for TimeOfDay {
    type Err = ParseTimeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseTimeError(s.to_owned());
        let (h, m) = s.trim().split_once(':').ok_or_else(err)?;
        if m.len() != 2 {
            return Err(err());
        }
        let hour: u8 = h.parse().map_err(|_| err())?;
        let minute: u8 = m.parse().map_err(|_| err())?;
        Self::new(hour, minute).ok_or_else(err)
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.0 / 60, self.0 % 60)
    }
}

impl TryFrom<String> for TimeOfDay {
    type Error = ParseTimeError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<TimeOfDay> for String {
    fn from(t: TimeOfDay) -> Self {
        t.to_string()
    }
}

/// One schedule window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRule {
    /// Start of the window (inclusive).
    pub from: TimeOfDay,
    /// End of the window (exclusive). Earlier than `from` means the window
    /// wraps past midnight, e.g. `23:00`–`07:00`.
    pub to: TimeOfDay,
    /// Rate cap while the window is active.
    pub max_rate: Rate,
}

impl ScheduleRule {
    /// Whether `now` falls inside this window.
    #[must_use]
    pub fn contains(&self, now: TimeOfDay) -> bool {
        let (from, to, t) = (self.from.0, self.to.0, now.0);
        match from.cmp(&to) {
            std::cmp::Ordering::Less => from <= t && t < to,
            std::cmp::Ordering::Greater => t >= from || t < to,
            // from == to: the whole day.
            std::cmp::Ordering::Equal => true,
        }
    }
}

/// The rate cap at `now`: the first matching rule's rate, else `default`.
#[must_use]
pub fn ceiling_at(rules: &[ScheduleRule], default: Rate, now: TimeOfDay) -> Rate {
    rules
        .iter()
        .find(|r| r.contains(now))
        .map_or(default, |r| r.max_rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> TimeOfDay {
        s.parse().unwrap()
    }

    fn rule(from: &str, to: &str, rate: u64) -> ScheduleRule {
        ScheduleRule {
            from: t(from),
            to: t(to),
            max_rate: Rate(rate),
        }
    }

    #[test]
    fn parses_and_formats_times() {
        assert_eq!(t("07:05").minutes(), 7 * 60 + 5);
        assert_eq!(t("23:59").to_string(), "23:59");
        for bad in ["24:00", "7", "07:5", "07:60", "ab:cd", ""] {
            assert!(bad.parse::<TimeOfDay>().is_err(), "{bad}");
        }
    }

    #[test]
    fn plain_window() {
        let r = rule("09:00", "17:00", 1);
        assert!(!r.contains(t("08:59")));
        assert!(r.contains(t("09:00")));
        assert!(r.contains(t("16:59")));
        assert!(!r.contains(t("17:00")));
    }

    #[test]
    fn window_wrapping_midnight() {
        let r = rule("23:00", "07:00", 1);
        assert!(r.contains(t("23:30")));
        assert!(r.contains(t("00:00")));
        assert!(r.contains(t("06:59")));
        assert!(!r.contains(t("07:00")));
        assert!(!r.contains(t("12:00")));
    }

    #[test]
    fn first_match_wins_else_default() {
        let rules = [rule("23:00", "07:00", 900), rule("00:00", "12:00", 100)];
        assert_eq!(ceiling_at(&rules, Rate(350), t("01:00")), Rate(900));
        assert_eq!(ceiling_at(&rules, Rate(350), t("08:00")), Rate(100));
        assert_eq!(ceiling_at(&rules, Rate(350), t("15:00")), Rate(350));
    }
}
