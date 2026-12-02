//! Types for the hub's local HTTP API, shared by the hub and the CLI.

use serde::{Deserialize, Serialize};

/// Reply to `POST /api/tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCreated {
    /// ID of the new task.
    pub task_id: i64,
    /// ID of the item the task produced, when it finished immediately.
    pub item_id: Option<i64>,
    /// Every task created, when one request queued several items.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_ids: Vec<i64>,
}

/// Reply to `POST /api/pair`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairCode {
    /// One-time ticket to paste into `seepd edge pair`.
    pub ticket: String,
    /// Seconds until the ticket expires.
    pub expires_in_secs: u64,
}

/// Reply to `GET /api/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubStatus {
    /// The hub's endpoint ID (public key).
    pub node_id: String,
    /// Number of paired edges.
    pub peers: u64,
    /// Number of published items.
    pub items: u64,
}

/// Error body returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// What went wrong.
    pub error: String,
}

/// One configured module, for `GET /api/modules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleInfo {
    /// Name used on the command line.
    pub name: String,
    /// Module type, e.g. `jellyfin`.
    pub kind: String,
    /// How it reaches content: `local`, `service`, or `exec`.
    pub transport: crate::Transport,
    /// Path, URL, or command it points at (no secrets).
    pub target: String,
    /// Profile used when a task names none.
    pub profile: Option<String>,
}

/// Something a module offers, for `GET /api/modules/{name}/items`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// ID to pass to `seepd hub add <module> <id>`, or to browse into when
    /// `kind` is `folder`.
    pub id: String,
    /// Human-readable title.
    pub title: String,
    /// `video`, `audio`, `file`, ... or `folder` for a series, channel, or
    /// feed that holds more entries.
    #[serde(default = "default_entry_kind")]
    pub kind: String,
    /// Series, channel, show, or album it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Size of the original in bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Publish or added date, as the source gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// Running time in seconds, when known; lets the edge estimate the size
    /// after a profile shrinks it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
}

fn default_entry_kind() -> String {
    "file".to_owned()
}

/// One task, for `GET /api/tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskInfo {
    /// Task ID.
    pub id: i64,
    /// Module that handles it.
    pub module: String,
    /// Module arguments.
    pub args: Vec<String>,
    /// Transform profile, if any.
    pub profile: Option<String>,
    /// `queued`, `fetching`, `transforming`, `ready`, `failed`, ...
    pub state: String,
    /// Why it failed.
    pub error: Option<String>,
    /// Unix time of the last state change.
    pub updated_at: i64,
}

/// A transform profile, as the edge sees it when choosing one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileInfo {
    /// Profile name.
    pub name: String,
    /// Kind of the result: `video` or `audio`.
    pub kind: String,
    /// Rough bitrate in kbit/s, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kbps: Option<u32>,
}

/// What the hub can fetch: its modules and profiles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    /// Configured modules.
    pub modules: Vec<ModuleInfo>,
    /// Transform profiles, by name.
    pub profiles: Vec<ProfileInfo>,
}
