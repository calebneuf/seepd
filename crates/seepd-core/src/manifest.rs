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
    /// What the item is (movie, episode, ...) for shelving on the edge.
    /// Absent from hubs older than M4.
    #[serde(default, skip_serializing_if = "ItemMeta::is_empty")]
    pub meta: ItemMeta,
    /// The hub task that produced it, so the edge can match it to what it
    /// asked for. Absent from older hubs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<i64>,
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
        "html" | "htm" => "page",
        "pmtiles" => "map",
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

/// Descriptive metadata for an item, used by the edge to shelve it
/// (movies, TV, socials, ...) and to order episodes. Every field is
/// optional; unknown fields from newer hubs are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemMeta {
    /// Shelf: `movies`, `tv`, `socials`, `books`, `podcasts`, `music`,
    /// `videos`, `forecasts`, `maps`, or `cameras`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    /// Show, channel, podcast, or album the item belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    /// Season number, for episodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    /// Episode (or track) number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    /// The item's own name without the series prefix, e.g. `Pilot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Release year.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
    /// Publish or air date, `YYYY-MM-DD` when the source allows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// Running time of the original, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    /// Short summary, at most [`ItemMeta::MAX_SUMMARY`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// A newer item in the same collection and series replaces this one
    /// (forecasts, camera digests): the edge keeps only the newest.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub latest_only: bool,
    /// The hub profile the file was shrunk with, or `none` for the
    /// original as the source had it. Absent from older hubs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

impl ItemMeta {
    /// Longest summary kept; sources can send whole essays.
    pub const MAX_SUMMARY: usize = 600;

    /// Whether nothing is known.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Sets the summary, trimmed and capped at [`Self::MAX_SUMMARY`] chars.
    #[must_use]
    pub fn with_summary(mut self, text: Option<&str>) -> Self {
        self.summary = text.map(str::trim).filter(|t| !t.is_empty()).map(|t| {
            if t.chars().count() <= Self::MAX_SUMMARY {
                t.to_owned()
            } else {
                let mut s: String = t.chars().take(Self::MAX_SUMMARY - 1).collect();
                s.push('…');
                s
            }
        });
        self
    }

    /// Guesses metadata from a bare title or file stem, for sources that
    /// say nothing (folders, `add file`): `Show S01E02 Name` is an episode,
    /// `Film (1999)` is a movie.
    #[must_use]
    pub fn guess(title: &str, kind: &str) -> Self {
        if let Some(m) = guess_episode(title) {
            return m;
        }
        if kind == "video"
            && let Some((name, year)) = guess_movie(title)
        {
            return Self {
                collection: Some("movies".into()),
                name: Some(name),
                year: Some(year),
                ..Self::default()
            };
        }
        Self::default()
    }
}

/// `Show.Name.S01E02.Title` / `Show Name - s1e2 - Title`.
fn guess_episode(title: &str) -> Option<ItemMeta> {
    let bytes = title.as_bytes();
    for i in 0..bytes.len() {
        if !(bytes[i] == b'S' || bytes[i] == b's') {
            continue;
        }
        if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
            continue;
        }
        let rest = &title[i + 1..];
        let s_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        if s_len == 0 || s_len > 2 {
            continue;
        }
        let after_s = &rest[s_len..];
        let Some(after_e) = after_s.strip_prefix(['E', 'e']) else {
            continue;
        };
        let e_len = after_e.bytes().take_while(u8::is_ascii_digit).count();
        if e_len == 0 || e_len > 3 {
            continue;
        }
        let season: u32 = rest[..s_len].parse().ok()?;
        let episode: u32 = after_e[..e_len].parse().ok()?;
        let tidy = |s: &str| {
            s.replace(['.', '_'], " ")
                .trim_matches(|c: char| c.is_whitespace() || c == '-')
                .to_owned()
        };
        let series = tidy(&title[..i]);
        let name = tidy(&after_e[e_len..]);
        return Some(ItemMeta {
            collection: Some("tv".into()),
            series: (!series.is_empty()).then_some(series),
            season: Some(season),
            episode: Some(episode),
            name: (!name.is_empty()).then_some(name),
            ..ItemMeta::default()
        });
    }
    None
}

/// `Name (1999)` → (`Name`, 1999).
fn guess_movie(title: &str) -> Option<(String, u32)> {
    let open = title.rfind('(')?;
    let inner = title[open + 1..].strip_suffix(')')?;
    let year: u32 = inner.parse().ok()?;
    if !(1880..=2100).contains(&year) {
        return None;
    }
    let name = title[..open].trim();
    (!name.is_empty()).then(|| (name.to_owned(), year))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_episodes_and_movies() {
        let m = ItemMeta::guess("Demo.Show.S01E02.Pilot", "video");
        assert_eq!(m.collection.as_deref(), Some("tv"));
        assert_eq!(m.series.as_deref(), Some("Demo Show"));
        assert_eq!((m.season, m.episode), (Some(1), Some(2)));
        assert_eq!(m.name.as_deref(), Some("Pilot"));

        let m = ItemMeta::guess("Other - s3e10", "video");
        assert_eq!(m.series.as_deref(), Some("Other"));
        assert_eq!(m.name, None);

        let m = ItemMeta::guess("Big Film (1999)", "video");
        assert_eq!(m.collection.as_deref(), Some("movies"));
        assert_eq!(m.year, Some(1999));

        assert!(ItemMeta::guess("Big Film (1999)", "audio").is_empty());
        assert!(ItemMeta::guess("Sunset notes", "video").is_empty());
        assert!(ItemMeta::guess("Bass E01", "video").is_empty());
    }

    #[test]
    fn summary_is_capped() {
        let long = "x".repeat(2000);
        let m = ItemMeta::default().with_summary(Some(&long));
        assert_eq!(m.summary.unwrap().chars().count(), ItemMeta::MAX_SUMMARY);
        assert_eq!(ItemMeta::default().with_summary(Some("  ")).summary, None);
    }

    #[test]
    fn old_manifests_still_parse() {
        let json = r#"{"cursor":1,"item_id":2,"title":"t","kind":"file","blobs":[]}"#;
        let m: Manifest = serde_json::from_str(json).unwrap();
        assert!(m.meta.is_empty());
        assert!(!serde_json::to_string(&m).unwrap().contains("meta"));
    }
}
