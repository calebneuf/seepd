//! The `seepd.toml` configuration file.
//!
//! Every field has a default, so an empty file (or no file) is valid.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::units::{ByteSize, Rate};

/// Top-level configuration shared by both roles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Settings that apply to every role.
    pub general: GeneralConfig,
    /// Settings used only by `seepd edge`.
    pub edge: EdgeConfig,
}

/// Settings that apply to every role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeneralConfig {
    /// Where databases, blobs, and tool downloads live.
    pub data_dir: PathBuf,
    /// Log filter, e.g. `"info"` or `"seepd_hub=debug,info"`.
    /// The `RUST_LOG` environment variable overrides it.
    pub log: String,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
            log: "info".to_owned(),
        }
    }
}

/// Settings used only by `seepd edge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EdgeConfig {
    /// Hard cap on seep bandwidth. Keep it below the link speed so
    /// interactive traffic always has headroom.
    pub max_rate: Rate,
    /// Disk space the edge library may use before evicting old items.
    pub quota: ByteSize,
}

impl Default for EdgeConfig {
    fn default() -> Self {
        Self {
            max_rate: Rate(350_000),
            quota: ByteSize(100_000_000_000),
        }
    }
}

/// Errors from loading or writing configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("cannot read config {path}")]
    Read {
        /// File that failed.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The file is not valid TOML or has unknown/invalid fields.
    #[error("invalid config")]
    Parse(#[from] toml::de::Error),
    /// The config could not be serialized.
    #[error("cannot serialize config")]
    Serialize(#[from] toml::ser::Error),
}

impl Config {
    /// Parses a config from TOML text.
    pub fn from_toml_str(text: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(text)?)
    }

    /// Reads and parses a config file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::from_toml_str(&text)
    }

    /// Renders the config as TOML.
    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        Ok(toml::to_string_pretty(self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_is_default() {
        assert_eq!(Config::from_toml_str("").unwrap(), Config::default());
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let cfg = Config::from_toml_str("[edge]\nmax_rate = \"200kbps\"\n").unwrap();
        assert_eq!(cfg.edge.max_rate, Rate(200_000));
        assert_eq!(cfg.edge.quota, EdgeConfig::default().quota);
        assert_eq!(cfg.general, GeneralConfig::default());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        assert!(Config::from_toml_str("[edge]\nmax_speed = \"1Mbps\"\n").is_err());
    }

    #[test]
    fn default_round_trips() {
        let text = Config::default().to_toml_string().unwrap();
        assert_eq!(Config::from_toml_str(&text).unwrap(), Config::default());
    }
}
