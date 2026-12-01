//! The `seepd.toml` configuration file.
//!
//! Every field has a default, so an empty file (or no file) is valid.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::module::{ModuleConfig, Profile};
use crate::schedule::ScheduleRule;
use crate::units::{ByteSize, HumanDuration, Rate};

/// Top-level configuration shared by both roles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Settings that apply to every role.
    pub general: GeneralConfig,
    /// How hub and edge reach each other.
    pub link: LinkConfig,
    /// Settings used only by `seepd hub`.
    pub hub: HubConfig,
    /// Settings used only by `seepd edge`.
    pub edge: EdgeConfig,
}

/// How hub and edge reach each other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinkConfig {
    /// Connectivity mode.
    pub mode: LinkMode,
    /// Local UDP address to bind, e.g. `"0.0.0.0:7842"` for a fixed port you
    /// can forward. Unset binds a random port on all interfaces.
    pub bind: Option<SocketAddr>,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            mode: LinkMode::N0,
            bind: None,
        }
    }
}

/// Connectivity mode for the link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkMode {
    /// Use the public iroh relays and DNS address lookup. Works through NAT
    /// and CGNAT with no setup; relays only see encrypted traffic.
    N0,
    /// Direct connections only, no relays or lookup. For LAN or an existing
    /// VPN where both sides can reach each other.
    Direct,
}

/// Settings used only by `seepd hub`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HubConfig {
    /// Address of the local management API. It has no authentication yet,
    /// so keep it on loopback.
    pub api_listen: SocketAddr,
    /// The ffmpeg program used by transform profiles.
    pub ffmpeg: PathBuf,
    /// How many module tasks (fetch + transform) may run at once.
    pub max_jobs: usize,
    /// Source modules, written as `[[hub.module]]`.
    #[serde(rename = "module", skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<ModuleConfig>,
    /// Transform profiles added to or overriding the built-ins, written as
    /// `[hub.profile.<name>]`.
    #[serde(rename = "profile", skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, Profile>,
}

impl HubConfig {
    /// Built-in profiles merged with the configured ones.
    #[must_use]
    pub fn all_profiles(&self) -> BTreeMap<String, Profile> {
        let mut all = crate::module::builtin_profiles();
        all.extend(self.profiles.clone());
        all
    }
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            api_listen: SocketAddr::from(([127, 0, 0, 1], 8790)),
            ffmpeg: PathBuf::from("ffmpeg"),
            max_jobs: 2,
            modules: Vec::new(),
            profiles: BTreeMap::new(),
        }
    }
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
    /// Time-of-day windows with their own caps; first match wins, and
    /// `max_rate` applies outside them. Written as `[[edge.schedule]]`.
    pub schedule: Vec<ScheduleRule>,
    /// Back off automatically when the link gets busy.
    pub adaptive: AdaptiveConfig,
    /// The web page for watching and managing the edge.
    pub ui: UiConfig,
}

/// The edge's web page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// Serve the page while `seepd edge` runs.
    pub enabled: bool,
    /// Where to listen. The default is reachable from the whole LAN so
    /// phones and TVs in the van can use it. Set a password from the page
    /// or with `seepd edge password` before using an untrusted network.
    pub listen: SocketAddr,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            listen: SocketAddr::from(([0, 0, 0, 0], 8791)),
        }
    }
}

impl Default for EdgeConfig {
    fn default() -> Self {
        Self {
            max_rate: Rate(350_000),
            quota: ByteSize(100_000_000_000),
            schedule: Vec::new(),
            adaptive: AdaptiveConfig::default(),
            ui: UiConfig::default(),
        }
    }
}

/// Settings for the delay-based adaptive rate controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdaptiveConfig {
    /// Turn adaptive yield on or off. Off means "always use the cap".
    pub enabled: bool,
    /// How much extra round-trip delay seepd may add before it backs off.
    /// Lower is gentler on interactive traffic; higher seeps faster.
    pub target_delay: HumanDuration,
    /// How often to measure round-trip time. Each probe costs ~100 bytes.
    pub probe_every: HumanDuration,
}

impl Default for AdaptiveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            target_delay: HumanDuration(Duration::from_millis(100)),
            probe_every: HumanDuration(Duration::from_secs(2)),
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

    /// Reads and parses a config file. A relative `data_dir` is taken as
    /// relative to the file's folder, so `seepd -c /etc/seepd/seepd.toml`
    /// works from any working directory.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        let mut config = Self::from_toml_str(&text)?;
        if config.general.data_dir.is_relative()
            && let Some(dir) = path.parent()
        {
            config.general.data_dir = dir.join(&config.general.data_dir);
        }
        Ok(config)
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
    fn link_and_hub_sections() {
        let cfg = Config::from_toml_str(
            "[link]\nmode = \"direct\"\nbind = \"0.0.0.0:7842\"\n[hub]\napi_listen = \"127.0.0.1:9000\"\n",
        )
        .unwrap();
        assert_eq!(cfg.link.mode, LinkMode::Direct);
        assert_eq!(cfg.link.bind, Some(SocketAddr::from(([0, 0, 0, 0], 7842))));
        assert_eq!(cfg.hub.api_listen.port(), 9000);
    }

    #[test]
    fn edge_schedule_and_adaptive() {
        let cfg = Config::from_toml_str(
            r#"
            [edge]
            max_rate = "300kbps"

            [edge.adaptive]
            target_delay = "60ms"

            [[edge.schedule]]
            from = "23:00"
            to = "07:00"
            max_rate = "450kbps"

            [[edge.schedule]]
            from = "09:00"
            to = "17:00"
            max_rate = "0bps"
            "#,
        )
        .unwrap();
        assert_eq!(cfg.edge.schedule.len(), 2);
        assert_eq!(cfg.edge.schedule[1].max_rate, Rate(0));
        assert_eq!(cfg.edge.adaptive.target_delay.0, Duration::from_millis(60));
        assert!(cfg.edge.adaptive.enabled);
        let text = cfg.to_toml_string().unwrap();
        assert_eq!(Config::from_toml_str(&text).unwrap(), cfg);
    }

    #[test]
    fn relative_data_dir_follows_the_config_file() {
        let dir = std::env::temp_dir().join(format!("seepd-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("seepd.toml");
        std::fs::write(
            &path,
            "[general]
data_dir = \"van-data\"
",
        )
        .unwrap();
        assert_eq!(
            Config::load(&path).unwrap().general.data_dir,
            dir.join("van-data")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn hub_modules_and_profiles() {
        let cfg = Config::from_toml_str(
            r#"
            [[hub.module]]
            name = "jf"
            kind = "jellyfin"
            url = "http://10.0.0.2:8096"
            api_key = "env:JF_KEY"
            profile = "video-480p"

            [[hub.module]]
            name = "pods"
            kind = "podcast"
            feeds = ["https://example.org/feed.xml"]

            [[hub.module]]
            name = "mine"
            kind = "exec"
            command = ["/config/tools/my-adapter", "--quiet"]
            timeout = "30m"

            [hub.profile.tiny]
            ext = "opus"
            kind = "audio"
            ffmpeg = ["-vn", "-c:a", "libopus", "-b:a", "16k"]
            "#,
        )
        .unwrap();
        let names: Vec<_> = cfg.hub.modules.iter().map(ModuleConfig::name).collect();
        assert_eq!(names, ["jf", "pods", "mine"]);
        assert_eq!(cfg.hub.modules[0].default_profile(), Some("video-480p"));
        assert_eq!(cfg.hub.modules[2].transport(), crate::Transport::Exec);
        let profiles = cfg.hub.all_profiles();
        assert!(profiles.contains_key("tiny") && profiles.contains_key("audio-speech"));
        let text = cfg.to_toml_string().unwrap();
        assert_eq!(Config::from_toml_str(&text).unwrap(), cfg);
        assert!(
            Config::from_toml_str(
                "[[hub.module]]
name = \"x\"
kind = \"folder\"
path = \"/a\"
url = \"y\"
"
            )
            .is_err(),
            "unknown module fields are rejected"
        );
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
