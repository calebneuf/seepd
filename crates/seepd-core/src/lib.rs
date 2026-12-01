//! Core types shared by the seepd hub and edge.
//!
//! This crate holds plain data types and parsing logic only. It does no
//! network or disk I/O beyond reading a config file, and it must never
//! depend on a module crate.

pub mod config;
pub mod task;
pub mod units;

pub use config::{Config, ConfigError};
pub use task::{Priority, TaskSpec};
pub use units::{ByteSize, ParseUnitError, Rate};
