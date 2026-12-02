//! Configuration for source modules ("addons") and transform profiles.
//!
//! A module finds items and fetches their originals on the hub. Each one
//! reaches its content in one of three ways ([`Transport`]):
//!
//! - **local**: files the hub can already see (`folder`).
//! - **service**: another app's HTTP API on its own port, usually a
//!   container on the same server (`plex`, `jellyfin`, `tubearchivist`), or a
//!   public feed (`podcast`).
//! - **exec**: a program the user installs on the hub that speaks the exec
//!   protocol (`exec`). This is how anything seepd does not ship itself gets
//!   plugged in.
//!
//! Written as `[[hub.module]]` tables in `seepd.toml`.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::units::HumanDuration;

/// One configured module. The `kind` field picks the variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ModuleConfig {
    /// Files in a folder on the hub (for example a share other apps write to).
    Folder(FolderModule),
    /// Episodes from public RSS/Atom podcast feeds.
    Podcast(PodcastModule),
    /// Items in your own Jellyfin server, through its API.
    Jellyfin(JellyfinModule),
    /// Items in your own Plex Media Server, through its API.
    Plex(PlexModule),
    /// Videos already archived by your own TubeArchivist server, through
    /// its API. Read-only: what to archive is decided in that app.
    Tubearchivist(TubeArchivistModule),
    /// Any program on the hub that speaks the exec protocol.
    Exec(ExecModule),
    /// Audiobooks in your own Audiobookshelf server, through its API.
    Audiobookshelf(AudiobookshelfModule),
    /// Weather forecasts for places you list, from Open-Meteo (open data).
    Forecast(ForecastModule),
    /// Offline map regions cut from the OpenStreetMap-based Protomaps build.
    Maps(MapsModule),
    /// Recent events from your own Frigate NVR: a digest page, and clips.
    Frigate(FrigateModule),
}

/// How a module reaches its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// Reads files the hub can see.
    Local,
    /// Talks to another app or feed over HTTP.
    Service,
    /// Runs a program on the hub.
    Exec,
}

impl std::fmt::Display for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Local => "local",
            Self::Service => "service",
            Self::Exec => "exec",
        })
    }
}

impl ModuleConfig {
    /// The name used on the command line, e.g. `seepd hub browse <name>`.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Folder(m) => &m.name,
            Self::Podcast(m) => &m.name,
            Self::Jellyfin(m) => &m.name,
            Self::Plex(m) => &m.name,
            Self::Tubearchivist(m) => &m.name,
            Self::Exec(m) => &m.name,
            Self::Audiobookshelf(m) => &m.name,
            Self::Forecast(m) => &m.name,
            Self::Maps(m) => &m.name,
            Self::Frigate(m) => &m.name,
        }
    }

    /// The module type, as written in `kind`.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Folder(_) => "folder",
            Self::Podcast(_) => "podcast",
            Self::Jellyfin(_) => "jellyfin",
            Self::Plex(_) => "plex",
            Self::Tubearchivist(_) => "tubearchivist",
            Self::Exec(_) => "exec",
            Self::Audiobookshelf(_) => "audiobookshelf",
            Self::Forecast(_) => "forecast",
            Self::Maps(_) => "maps",
            Self::Frigate(_) => "frigate",
        }
    }

    /// How this module reaches its content.
    #[must_use]
    pub fn transport(&self) -> Transport {
        match self {
            Self::Folder(_) => Transport::Local,
            Self::Podcast(_)
            | Self::Jellyfin(_)
            | Self::Plex(_)
            | Self::Tubearchivist(_)
            | Self::Audiobookshelf(_)
            | Self::Forecast(_)
            | Self::Frigate(_) => Transport::Service,
            Self::Exec(_) | Self::Maps(_) => Transport::Exec,
        }
    }

    /// Profile applied when a task names none. `None` sends originals as-is.
    #[must_use]
    pub fn default_profile(&self) -> Option<&str> {
        match self {
            Self::Folder(m) => m.profile.as_deref(),
            Self::Podcast(m) => m.profile.as_deref(),
            Self::Jellyfin(m) => m.profile.as_deref(),
            Self::Plex(m) => m.profile.as_deref(),
            Self::Tubearchivist(m) => m.profile.as_deref(),
            Self::Exec(m) => m.profile.as_deref(),
            Self::Audiobookshelf(m) => m.profile.as_deref(),
            Self::Frigate(m) => m.profile.as_deref(),
            Self::Forecast(_) | Self::Maps(_) => None,
        }
    }

    /// Whether watched status from the edge is passed on to this source.
    #[must_use]
    pub fn sync_watched(&self) -> bool {
        match self {
            Self::Jellyfin(m) => m.sync_watched,
            Self::Plex(m) => m.sync_watched,
            Self::Tubearchivist(m) => m.sync_watched,
            Self::Audiobookshelf(m) => m.sync_watched,
            _ => false,
        }
    }

    /// Where the module points: a path, URL, or command. For display only;
    /// never includes secrets.
    #[must_use]
    pub fn target(&self) -> String {
        match self {
            Self::Folder(m) => m.path.display().to_string(),
            Self::Podcast(m) => format!("{} feed(s)", m.feeds.len()),
            Self::Jellyfin(m) => m.url.clone(),
            Self::Plex(m) => m.url.clone(),
            Self::Tubearchivist(m) => m.url.clone(),
            Self::Exec(m) => m.command.join(" "),
            Self::Audiobookshelf(m) => m.url.clone(),
            Self::Forecast(m) => format!("{} place(s)", m.places.len()),
            Self::Maps(m) => format!("{} region(s)", m.regions.len()),
            Self::Frigate(m) => m.url.clone(),
        }
    }

    /// How often the hub fetches this module's entries again on its own,
    /// if at all (forecasts).
    #[must_use]
    pub fn refresh(&self) -> Option<Duration> {
        match self {
            Self::Forecast(m) if !m.refresh.0.is_zero() => Some(m.refresh.0),
            Self::Frigate(m) if !m.refresh.0.is_zero() => Some(m.refresh.0),
            _ => None,
        }
    }
}

/// A latitude or longitude in decimal degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Degrees(pub f64);

// Config values are compared whole; coordinates are never NaN in practice.
impl Eq for Degrees {}

/// `kind = "audiobookshelf"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudiobookshelfModule {
    /// Name used on the command line.
    pub name: String,
    /// Base URL, e.g. `"http://192.168.1.10:13378"`.
    pub url: String,
    /// API token: Settings → Users → your user → API token (or an API key).
    pub token: Secret,
    /// Default transform profile, e.g. `"audio-speech"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Mark books finished on the server when finished on the edge.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sync_watched: bool,
}

/// `kind = "forecast"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForecastModule {
    /// Name used on the command line.
    pub name: String,
    /// Places to forecast.
    #[serde(default)]
    pub places: Vec<Place>,
    /// Fetch every place again this often; `"0s"` only on request.
    #[serde(default = "default_forecast_refresh")]
    pub refresh: HumanDuration,
    /// `metric` (°C, km/h, mm) or `imperial` (°F, mph, in).
    #[serde(default)]
    pub units: Units,
    /// Forecast API base URL; only for testing or a self-hosted mirror.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    /// Add NOAA's aurora outlook to each page: the chance now and the Kp
    /// forecast for the next 3 days.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aurora: bool,
    /// NOAA space weather API base URL; only for testing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aurora_api: Option<String>,
}

fn default_forecast_refresh() -> HumanDuration {
    HumanDuration(Duration::from_secs(6 * 3600))
}

/// `kind = "frigate"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrigateModule {
    /// Name used on the command line.
    pub name: String,
    /// Frigate's API, e.g. `"http://192.168.1.10:5000"` (the internal,
    /// unauthenticated port).
    pub url: String,
    /// Bearer token, if Frigate sits behind an authenticating proxy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Secret>,
    /// How many days back the digest covers.
    #[serde(default = "default_frigate_days")]
    pub days: u32,
    /// Only these cameras; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cameras: Vec<String>,
    /// Only these labels (`person`, `car`, `dog`, ...); empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Most events in one digest, newest first.
    #[serde(default = "default_frigate_max")]
    pub max_events: u32,
    /// Make a fresh digest this often; `"0s"` only on request.
    #[serde(default = "default_frigate_refresh")]
    pub refresh: HumanDuration,
    /// Profile for event clips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

fn default_frigate_days() -> u32 {
    2
}

fn default_frigate_max() -> u32 {
    60
}

fn default_frigate_refresh() -> HumanDuration {
    HumanDuration(Duration::from_secs(6 * 3600))
}

/// A named spot on the map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    /// Shown as the forecast's title.
    pub name: String,
    /// Latitude, -90 to 90.
    pub lat: Degrees,
    /// Longitude, -180 to 180.
    pub lon: Degrees,
}

/// Measurement units for forecasts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Units {
    /// °C, km/h, mm.
    #[default]
    Metric,
    /// °F, mph, inches.
    Imperial,
}

/// `kind = "maps"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapsModule {
    /// Name used on the command line.
    pub name: String,
    /// Regions to offer.
    #[serde(default)]
    pub regions: Vec<Region>,
    /// The `pmtiles` program (github.com/protomaps/go-pmtiles); the Docker
    /// image includes it.
    #[serde(default = "default_pmtiles")]
    pub pmtiles: std::path::PathBuf,
    /// Map archive to cut regions from: a URL or path to a `.pmtiles`
    /// file. Default: the newest daily Protomaps build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Kill an extract that runs longer than this.
    #[serde(default = "default_maps_timeout")]
    pub timeout: HumanDuration,
}

fn default_pmtiles() -> std::path::PathBuf {
    "pmtiles".into()
}

fn default_maps_timeout() -> HumanDuration {
    HumanDuration(Duration::from_secs(6 * 3600))
}

/// A rectangle of map to keep offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    /// Shown as the map's title, e.g. `"Utah"`.
    pub name: String,
    /// West, south, east, north, in degrees.
    pub bbox: [Degrees; 4],
    /// Most detailed zoom kept: 12 shows towns and main roads, 14 every
    /// street; each step roughly quadruples the size.
    #[serde(default = "default_maxzoom")]
    pub maxzoom: u8,
}

fn default_maxzoom() -> u8 {
    13
}

/// `kind = "folder"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderModule {
    /// Name used on the command line.
    pub name: String,
    /// Folder to list, as seen by the hub (inside the container on Docker).
    pub path: std::path::PathBuf,
    /// Default transform profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// `kind = "podcast"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PodcastModule {
    /// Name used on the command line.
    pub name: String,
    /// Feed URLs.
    #[serde(default)]
    pub feeds: Vec<String>,
    /// Default transform profile, e.g. `"audio-speech"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// `kind = "jellyfin"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JellyfinModule {
    /// Name used on the command line.
    pub name: String,
    /// Base URL, e.g. `"http://192.168.1.10:8096"`.
    pub url: String,
    /// API key from Dashboard → API Keys.
    pub api_key: Secret,
    /// Default transform profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Tell the server when something is watched (or marked unwatched) on
    /// the edge. Off by default: it is the only thing seepd ever changes
    /// there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sync_watched: bool,
    /// Jellyfin user whose watched status `sync_watched` updates. Default:
    /// the first administrator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

/// `kind = "plex"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlexModule {
    /// Name used on the command line.
    pub name: String,
    /// The server's LAN URL, e.g. `"http://192.168.1.10:32400"`.
    pub url: String,
    /// Your `X-Plex-Token`.
    pub token: Secret,
    /// Default transform profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Tell the server when something is watched (or marked unwatched) on
    /// the edge. Off by default: it is the only thing seepd ever changes
    /// there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sync_watched: bool,
}

/// `kind = "tubearchivist"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TubeArchivistModule {
    /// Name used on the command line.
    pub name: String,
    /// Base URL, e.g. `"http://192.168.1.10:8000"`.
    pub url: String,
    /// API token from the app's settings page.
    pub token: Secret,
    /// Default transform profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Tell the server when something is watched (or marked unwatched) on
    /// the edge. Off by default: it is the only thing seepd ever changes
    /// there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sync_watched: bool,
}

/// `kind = "exec"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecModule {
    /// Name used on the command line.
    pub name: String,
    /// Program and leading arguments. seepd appends `list [query]` or
    /// `fetch <id> <dir>`; see `docs/modules.md`.
    pub command: Vec<String>,
    /// Kill a `fetch` that runs longer than this. `list` gets 1/10 of it,
    /// at least 30 s.
    #[serde(default = "default_exec_timeout")]
    pub timeout: HumanDuration,
    /// Default transform profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

fn default_exec_timeout() -> HumanDuration {
    HumanDuration(Duration::from_secs(2 * 3600))
}

/// A secret such as an API key. Write it inline, or as `"env:NAME"` to read
/// environment variable `NAME` when used (handy for Docker templates).
/// Debug output never shows it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl Secret {
    /// The secret's value, reading the environment for `env:` secrets.
    pub fn resolve(&self) -> Result<String, String> {
        match self.0.strip_prefix("env:") {
            Some(var) => {
                std::env::var(var).map_err(|_| format!("environment variable {var} is not set"))
            }
            None => Ok(self.0.clone()),
        }
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.starts_with("env:") {
            write!(f, "Secret({})", self.0)
        } else {
            f.write_str("Secret(***)")
        }
    }
}

/// A transform profile: how ffmpeg turns an original into a small artifact.
/// Written as `[hub.profile.<name>]`; overrides a built-in of the same name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Output file extension, e.g. `"webm"`.
    pub ext: String,
    /// Item kind of the result: `video`, `audio`, ...
    pub kind: String,
    /// ffmpeg output options, placed between `-i <input>` and the output path.
    pub ffmpeg: Vec<String>,
    /// Rough total bitrate of the result in kbit/s (video plus audio), used
    /// to estimate sizes before anything is fetched. Unknown if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kbps: Option<u32>,
}

/// The profiles seepd ships with, by name.
#[must_use]
#[rustfmt::skip]
pub fn builtin_profiles() -> BTreeMap<String, Profile> {
    fn p(ext: &str, kind: &str, kbps: u32, args: &[&str]) -> Profile {
        Profile {
            ext: ext.to_owned(),
            kind: kind.to_owned(),
            ffmpeg: args.iter().map(|s| (*s).to_owned()).collect(),
            kbps: Some(kbps),
        }
    }
    let video_480p = p(
        "webm",
        "video",
        270,
        &[
            "-map", "0:v:0", "-map", "0:a:0?", "-sn",
            "-vf", "scale=-2:'min(480,ih)'",
            "-c:v", "libsvtav1", "-preset", "8", "-b:v", "220k", "-g", "240",
            "-c:a", "libopus", "-b:a", "48k", "-ac", "2",
        ],
    );
    let video_720p = p(
        "webm",
        "video",
        515,
        &[
            "-map", "0:v:0", "-map", "0:a:0?", "-sn",
            "-vf", "scale=-2:'min(720,ih)'",
            "-c:v", "libsvtav1", "-preset", "8", "-b:v", "450k", "-g", "240",
            "-c:a", "libopus", "-b:a", "64k", "-ac", "2",
        ],
    );
    let video_480p_h264 = p(
        "mp4",
        "video",
        420,
        &[
            "-map", "0:v:0", "-map", "0:a:0?", "-sn",
            "-vf", "scale=-2:'min(480,ih)'",
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "30",
            "-maxrate", "450k", "-bufsize", "900k",
            "-c:a", "aac", "-b:a", "64k", "-ac", "2",
            "-movflags", "+faststart",
        ],
    );
    let talk = p(
        "webm",
        "video",
        135,
        &[
            "-map", "0:v:0", "-map", "0:a:0?", "-sn",
            "-vf", "scale=-2:'min(480,ih)',fps=15",
            "-c:v", "libsvtav1", "-preset", "8", "-b:v", "100k", "-g", "300",
            "-c:a", "libopus", "-b:a", "32k", "-ac", "1",
        ],
    );
    let speech = p(
        "opus",
        "audio",
        28,
        &["-vn", "-c:a", "libopus", "-b:a", "28k", "-ac", "1", "-application", "voip"],
    );
    let music = p("opus", "audio", 96, &["-vn", "-c:a", "libopus", "-b:a", "96k"]);
    BTreeMap::from([
        ("video-480p".to_owned(), video_480p),
        ("video-720p".to_owned(), video_720p),
        ("video-480p-h264".to_owned(), video_480p_h264),
        ("video-talk".to_owned(), talk),
        ("audio-speech".to_owned(), speech),
        ("audio-music".to_owned(), music),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_from_env_and_hidden_in_debug() {
        let inline = Secret("abc".into());
        assert_eq!(inline.resolve().unwrap(), "abc");
        assert!(!format!("{inline:?}").contains("abc"));
        let missing = Secret("env:SEEPD_TEST_SURELY_UNSET".into());
        assert!(missing.resolve().is_err());
    }

    #[test]
    fn builtin_profiles_are_sane() {
        let profiles = builtin_profiles();
        assert!(profiles.contains_key("audio-speech"));
        for (name, p) in profiles {
            assert!(!p.ffmpeg.is_empty(), "{name}");
            assert!(matches!(p.kind.as_str(), "video" | "audio"), "{name}");
        }
    }
}
