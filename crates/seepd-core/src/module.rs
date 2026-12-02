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
        }
    }

    /// How this module reaches its content.
    #[must_use]
    pub fn transport(&self) -> Transport {
        match self {
            Self::Folder(_) => Transport::Local,
            Self::Podcast(_) | Self::Jellyfin(_) | Self::Plex(_) | Self::Tubearchivist(_) => {
                Transport::Service
            }
            Self::Exec(_) => Transport::Exec,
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
        }
    }

    /// Whether watched status from the edge is passed on to this source.
    #[must_use]
    pub fn sync_watched(&self) -> bool {
        match self {
            Self::Jellyfin(m) => m.sync_watched,
            Self::Plex(m) => m.sync_watched,
            Self::Tubearchivist(m) => m.sync_watched,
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
        }
    }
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
