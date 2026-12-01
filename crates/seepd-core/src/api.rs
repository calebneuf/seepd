//! Types for the hub's local HTTP API, shared by the hub and the CLI.

use serde::{Deserialize, Serialize};

/// Reply to `POST /api/tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCreated {
    /// ID of the new task.
    pub task_id: i64,
    /// ID of the item the task produced, when it finished immediately.
    pub item_id: Option<i64>,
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
