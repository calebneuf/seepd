//! Manifests: what the hub announces to edges for each deliverable item.

use serde::{Deserialize, Serialize};

/// One item published in the hub's feed, plus the blobs that make it up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Position in the hub feed. Edges resume from the last cursor they saw.
    pub cursor: i64,
    /// The hub's ID for the item.
    pub item_id: i64,
    /// Human-readable title.
    pub title: String,
    /// What kind of thing this is: `file`, `video`, `audio`, `article`, ...
    pub kind: String,
    /// The item's blobs, in order.
    pub blobs: Vec<BlobRef>,
}

impl Manifest {
    /// Total size of all blobs in bytes.
    #[must_use]
    pub fn total_size(&self) -> u64 {
        self.blobs.iter().map(|b| b.size).sum()
    }
}

/// Guesses an item kind from a file name: `video`, `audio`, `image`, or
/// `file`.
#[must_use]
pub fn kind_of_file_name(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "webm" | "mp4" | "m4v" | "mkv" | "mov" | "ogv" | "avi" => "video",
        "opus" | "ogg" | "oga" | "mp3" | "m4a" | "aac" | "flac" | "wav" => "audio",
        "jpg" | "jpeg" | "png" | "webp" | "avif" | "gif" => "image",
        _ => "file",
    }
}

/// A content-addressed blob that belongs to an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    /// What the blob is for: `file`, `media`, `thumb`, `subtitle`, ...
    pub role: String,
    /// File name to use when the blob is written out on the edge.
    pub name: String,
    /// BLAKE3 hash, lowercase hex.
    pub hash: String,
    /// Size in bytes.
    pub size: u64,
}
