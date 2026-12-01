//! Tasks: the unit of work a user hands to seepd.

use serde::{Deserialize, Serialize};

use crate::units::ByteSize;

/// Scheduling priority, from 0 (lowest) to 9 (highest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Priority(u8);

impl Priority {
    /// Lowest priority.
    pub const MIN: Self = Self(0);
    /// Highest priority.
    pub const MAX: Self = Self(9);
    /// Priority used when none is given.
    pub const DEFAULT: Self = Self(5);

    /// Returns `None` if `value` is above 9.
    #[must_use]
    pub const fn new(value: u8) -> Option<Self> {
        if value <= Self::MAX.0 {
            Some(Self(value))
        } else {
            None
        }
    }

    /// The numeric value, 0 to 9.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl Default for Priority {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Error for a priority outside 0..=9.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("priority must be between 0 and 9, got {0}")]
pub struct PriorityOutOfRange(pub u8);

impl TryFrom<u8> for Priority {
    type Error = PriorityOutOfRange;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value).ok_or(PriorityOutOfRange(value))
    }
}

impl From<Priority> for u8 {
    fn from(p: Priority) -> Self {
        p.0
    }
}

/// A request for the hub to fetch, transform, and deliver something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSpec {
    /// Name of the module that handles this task, e.g. `"folder"`.
    pub module: String,
    /// Module-specific arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// Transform profile to apply; `None` uses the module's default.
    #[serde(default)]
    pub profile: Option<String>,
    /// Scheduling priority.
    #[serde(default)]
    pub priority: Priority,
    /// Upper bound on bytes delivered to the edge; `None` means no limit.
    #[serde(default)]
    pub budget: Option<ByteSize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_bounds() {
        assert_eq!(Priority::new(0), Some(Priority::MIN));
        assert_eq!(Priority::new(9), Some(Priority::MAX));
        assert_eq!(Priority::new(10), None);
        assert_eq!(Priority::default().get(), 5);
    }

    #[test]
    fn task_spec_from_toml() {
        let spec: TaskSpec = toml::from_str(
            r#"
            module = "podcast"
            args = ["https://example.org/feed.xml"]
            priority = 7
            budget = "2GB"
            "#,
        )
        .unwrap();
        assert_eq!(spec.module, "podcast");
        assert_eq!(spec.priority.get(), 7);
        assert_eq!(spec.budget, Some(ByteSize(2_000_000_000)));
        assert_eq!(spec.profile, None);
    }

    #[test]
    fn task_spec_rejects_bad_priority() {
        let result: Result<TaskSpec, _> = toml::from_str(
            r#"module = "x"
priority = 12"#,
        );
        assert!(result.is_err());
    }
}
