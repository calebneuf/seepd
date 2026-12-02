//! Core types shared by the seepd hub and edge.
//!
//! This crate holds plain data types and parsing logic only. It does no
//! network or disk I/O beyond reading a config file, and it must never
//! depend on a module crate.

pub mod api;
pub mod config;
pub mod manifest;
pub mod module;
pub mod schedule;
pub mod task;
pub mod units;

pub use config::{Config, ConfigError, LinkMode};
pub use manifest::{BlobRef, ItemMeta, Manifest};
pub use module::{ModuleConfig, Profile, Secret, Transport};
pub use schedule::{ScheduleRule, TimeOfDay};
pub use task::{Priority, TaskSpec};
pub use units::{ByteSize, HumanDuration, ParseUnitError, Rate};
