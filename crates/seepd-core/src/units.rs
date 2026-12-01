//! Human-friendly sizes, bit rates, and durations: `"200GB"`, `"350kbps"`, `"2h"`.
//!
//! All of them serialize as strings so config files stay readable.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Error returned when a size or rate string cannot be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {kind} {input:?}: {reason}")]
pub struct ParseUnitError {
    kind: &'static str,
    input: String,
    reason: &'static str,
}

/// A number of bytes.
///
/// Accepts decimal (`B`, `kB`, `MB`, `GB`, `TB`) and binary (`KiB`, `MiB`,
/// `GiB`, `TiB`) suffixes, case-insensitively. A bare number means bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ByteSize(pub u64);

impl ByteSize {
    /// Approximate, human-friendly form for display, e.g. `"1.4 GB"`.
    /// Unlike `Display`, this does not round-trip.
    #[must_use]
    pub fn human(self) -> String {
        const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
        let mut value = self.0 as f64;
        let mut unit = 0;
        while value >= 1000.0 && unit < UNITS.len() - 1 {
            value /= 1000.0;
            unit += 1;
        }
        if unit == 0 {
            format!("{} B", self.0)
        } else {
            format!("{value:.1} {}", UNITS[unit])
        }
    }
}

/// A data rate in **bits** per second.
///
/// Accepts `bps`, `kbps`, `Mbps`, and `Gbps` (decimal, case-insensitive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Rate(pub u64);

impl Rate {
    /// The rate in bytes per second.
    #[must_use]
    pub fn bytes_per_sec(self) -> f64 {
        self.0 as f64 / 8.0
    }

    /// Approximate, human-friendly form, e.g. `"312 kbps"` or `"1.2 Mbps"`.
    #[must_use]
    pub fn human(self) -> String {
        let bps = self.0 as f64;
        if bps >= 1e9 {
            format!("{:.1} Gbps", bps / 1e9)
        } else if bps >= 1e6 {
            format!("{:.1} Mbps", bps / 1e6)
        } else if bps >= 1e3 {
            format!("{:.0} kbps", bps / 1e3)
        } else {
            format!("{} bps", self.0)
        }
    }
}

const K: u64 = 1_000;
const KI: u64 = 1_024;

const BYTE_UNITS: &[(&str, u64)] = &[
    ("", 1),
    ("b", 1),
    ("kb", K),
    ("mb", K.pow(2)),
    ("gb", K.pow(3)),
    ("tb", K.pow(4)),
    ("kib", KI),
    ("mib", KI.pow(2)),
    ("gib", KI.pow(3)),
    ("tib", KI.pow(4)),
];

const RATE_UNITS: &[(&str, u64)] = &[
    ("bps", 1),
    ("kbps", K),
    ("mbps", K.pow(2)),
    ("gbps", K.pow(3)),
];

/// Units used when formatting, largest first. Only exact multiples are used,
/// so formatting then parsing always round-trips.
const BYTE_DISPLAY: &[(&str, u64)] = &[
    ("TB", K.pow(4)),
    ("GB", K.pow(3)),
    ("MB", K.pow(2)),
    ("kB", K),
    ("TiB", KI.pow(4)),
    ("GiB", KI.pow(3)),
    ("MiB", KI.pow(2)),
    ("KiB", KI),
];

const RATE_DISPLAY: &[(&str, u64)] = &[("Gbps", K.pow(3)), ("Mbps", K.pow(2)), ("kbps", K)];

fn parse_with_units(
    kind: &'static str,
    input: &str,
    units: &[(&str, u64)],
) -> Result<u64, ParseUnitError> {
    let err = |reason| ParseUnitError {
        kind,
        input: input.to_owned(),
        reason,
    };

    let trimmed = input.trim();
    let split = trimmed
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(trimmed.len());
    let (number, suffix) = trimmed.split_at(split);
    if number.is_empty() {
        return Err(err("missing number"));
    }
    let value: f64 = number.parse().map_err(|_| err("bad number"))?;
    let suffix = suffix.trim().to_ascii_lowercase();
    let multiplier = units
        .iter()
        .find(|(name, _)| *name == suffix)
        .map(|(_, m)| *m)
        .ok_or_else(|| err("unknown unit"))?;

    let total = (value * multiplier as f64).round();
    if !total.is_finite() || total > u64::MAX as f64 {
        return Err(err("too large"));
    }
    Ok(total as u64)
}

fn format_with_units(
    f: &mut fmt::Formatter<'_>,
    value: u64,
    units: &[(&str, u64)],
    base: &str,
) -> fmt::Result {
    if value != 0
        && let Some((name, m)) = units.iter().find(|(_, m)| value.is_multiple_of(*m))
    {
        return write!(f, "{}{name}", value / m);
    }
    write!(f, "{value}{base}")
}

impl FromStr for ByteSize {
    type Err = ParseUnitError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_with_units("byte size", s, BYTE_UNITS).map(Self)
    }
}

impl FromStr for Rate {
    type Err = ParseUnitError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_with_units("rate", s, RATE_UNITS).map(Self)
    }
}

impl fmt::Display for ByteSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        format_with_units(f, self.0, BYTE_DISPLAY, "B")
    }
}

impl fmt::Display for Rate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        format_with_units(f, self.0, RATE_DISPLAY, "bps")
    }
}

macro_rules! string_conversions {
    ($ty:ty) => {
        impl TryFrom<String> for $ty {
            type Error = ParseUnitError;
            fn try_from(s: String) -> Result<Self, Self::Error> {
                s.parse()
            }
        }

        impl From<$ty> for String {
            fn from(v: $ty) -> Self {
                v.to_string()
            }
        }
    };
}

/// Short, approximate duration for people: `3725` → `"1h 2m"`, `45` → `"45s"`.
#[must_use]
pub fn human_secs(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, _) => format!("{m}m {s}s"),
        (0, _, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h"),
    }
}

string_conversions!(ByteSize);
string_conversions!(Rate);
string_conversions!(HumanDuration);

/// A duration written like `"100ms"`, `"90s"`, `"2h"`, or `"1h30m"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HumanDuration(pub std::time::Duration);

const DURATION_UNITS: &[(&str, u64)] = &[
    ("ms", 1),
    ("s", 1_000),
    ("m", 60_000),
    ("h", 3_600_000),
    ("d", 86_400_000),
];

impl FromStr for HumanDuration {
    type Err = ParseUnitError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = |reason| ParseUnitError {
            kind: "duration",
            input: s.to_owned(),
            reason,
        };
        let mut rest = s.trim();
        if rest.is_empty() {
            return Err(err("empty"));
        }
        let mut total_ms: u64 = 0;
        while !rest.is_empty() {
            let digits = rest
                .find(|c: char| !c.is_ascii_digit())
                .ok_or_else(|| err("missing unit"))?;
            if digits == 0 {
                return Err(err("missing number"));
            }
            let value: u64 = rest[..digits].parse().map_err(|_| err("bad number"))?;
            rest = &rest[digits..];
            let unit_len = rest
                .find(|c: char| c.is_ascii_digit())
                .unwrap_or(rest.len());
            let unit = rest[..unit_len].trim().to_ascii_lowercase();
            let ms = DURATION_UNITS
                .iter()
                .find(|(name, _)| *name == unit)
                .map(|(_, ms)| *ms)
                .ok_or_else(|| err("unknown unit"))?;
            total_ms = value
                .checked_mul(ms)
                .and_then(|v| total_ms.checked_add(v))
                .ok_or_else(|| err("too large"))?;
            rest = &rest[unit_len..];
        }
        Ok(Self(std::time::Duration::from_millis(total_ms)))
    }
}

impl fmt::Display for HumanDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ms = u64::try_from(self.0.as_millis()).unwrap_or(u64::MAX);
        let (name, unit) = DURATION_UNITS
            .iter()
            .rev()
            .find(|(_, unit)| ms != 0 && ms.is_multiple_of(*unit))
            .copied()
            .unwrap_or(("ms", 1));
        write!(f, "{}{name}", ms / unit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_byte_sizes() {
        assert_eq!("0".parse::<ByteSize>().unwrap(), ByteSize(0));
        assert_eq!("512".parse::<ByteSize>().unwrap(), ByteSize(512));
        assert_eq!("10 kB".parse::<ByteSize>().unwrap(), ByteSize(10_000));
        assert_eq!(
            "1.5GB".parse::<ByteSize>().unwrap(),
            ByteSize(1_500_000_000)
        );
        assert_eq!(
            "2GiB".parse::<ByteSize>().unwrap(),
            ByteSize(2 * 1024 * 1024 * 1024)
        );
        assert_eq!(
            "200gb".parse::<ByteSize>().unwrap(),
            ByteSize(200_000_000_000)
        );
    }

    #[test]
    fn parses_rates() {
        assert_eq!("350kbps".parse::<Rate>().unwrap(), Rate(350_000));
        assert_eq!("0.5 Mbps".parse::<Rate>().unwrap(), Rate(500_000));
        assert_eq!("350kbps".parse::<Rate>().unwrap().bytes_per_sec(), 43_750.0);
    }

    #[test]
    fn rejects_garbage() {
        assert!("".parse::<ByteSize>().is_err());
        assert!("GB".parse::<ByteSize>().is_err());
        assert!("10 parsecs".parse::<ByteSize>().is_err());
        assert!("1.2.3MB".parse::<ByteSize>().is_err());
        assert!("-5MB".parse::<ByteSize>().is_err());
        assert!(
            "350".parse::<Rate>().is_err(),
            "rates need an explicit unit"
        );
        assert!("99999999999999999999TB".parse::<ByteSize>().is_err());
    }

    #[test]
    fn durations() {
        use std::time::Duration;
        let d = |s: &str| s.parse::<HumanDuration>().unwrap().0;
        assert_eq!(d("100ms"), Duration::from_millis(100));
        assert_eq!(d("90s"), Duration::from_secs(90));
        assert_eq!(d("2h"), Duration::from_secs(7200));
        assert_eq!(d("1h30m"), Duration::from_secs(5400));
        assert_eq!(d("1d"), Duration::from_secs(86_400));
        for bad in ["", "10", "h", "5 parsecs", "-1s"] {
            assert!(bad.parse::<HumanDuration>().is_err(), "{bad}");
        }
        for s in ["100ms", "90s", "2h", "0ms"] {
            assert_eq!(s.parse::<HumanDuration>().unwrap().to_string(), s);
        }
    }

    #[test]
    fn human_sizes() {
        assert_eq!(ByteSize(999).human(), "999 B");
        assert_eq!(ByteSize(1_450_000).human(), "1.4 MB");
        assert_eq!(ByteSize(2_000_000_000).human(), "2.0 GB");
    }

    #[test]
    fn display_round_trips() {
        for s in ["0B", "512B", "10kB", "200GB", "2GiB", "1500MB"] {
            let v: ByteSize = s.parse().unwrap();
            assert_eq!(v.to_string().parse::<ByteSize>().unwrap(), v, "{s}");
        }
        for s in ["350kbps", "1Mbps", "123bps"] {
            let v: Rate = s.parse().unwrap();
            assert_eq!(v.to_string(), s);
        }
    }
}
