//! The library as the page sees it: every item with its metadata, cover,
//! and where playback was left.
//!
//! Like the rest of the public API this goes through the database only, so
//! it is safe to call from the page while the seeper runs.

use anyhow::Result;
use seepd_core::ItemMeta;
use seepd_db::Connection;
use seepd_db::rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::{edge_dir, governor, open_db, safe_file_name};

/// A share of the running time past which an item counts as watched, so
/// end credits don't keep it in "continue watching".
const FINISHED_SHARE: f64 = 0.92;
/// Or this close to the end, for long items.
const FINISHED_TAIL_SECS: f64 = 45.0;
/// Positions this early are not worth resuming from.
const MIN_RESUME_SECS: f64 = 15.0;

/// Where playback of an item was left.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Playback {
    /// Seconds in.
    pub position_secs: f64,
    /// Running time, as the player reported it.
    pub duration_secs: Option<f64>,
    /// Watched to the end (or marked watched).
    pub finished: bool,
    /// Unix time of the last update.
    pub updated_at: i64,
}

impl Playback {
    /// Seconds to resume from, if it's worth offering.
    #[must_use]
    pub fn resume_at(&self) -> Option<f64> {
        (!self.finished && self.position_secs >= MIN_RESUME_SECS).then_some(self.position_secs)
    }

    /// Share watched, 0 to 100, if the running time is known.
    #[must_use]
    pub fn percent(&self) -> Option<u8> {
        if self.finished {
            return Some(100);
        }
        let d = self.duration_secs.filter(|d| *d > 0.0)?;
        Some((self.position_secs / d * 100.0).clamp(0.0, 100.0) as u8)
    }
}

/// One library item: arrived or still on the way.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LibEntry {
    /// Edge-local item ID.
    pub id: i64,
    /// Title from the hub.
    pub title: String,
    /// `video`, `audio`, `image`, or `file`.
    pub kind: String,
    /// `pending`, `seeping`, or `complete`.
    pub state: String,
    /// Total bytes.
    pub size: u64,
    /// Verified bytes on disk.
    pub have: u64,
    /// Shelving metadata.
    pub meta: ItemMeta,
    /// Cover image file name, once the item is complete.
    pub cover: Option<String>,
    /// Unix time the hub announced it.
    pub created_at: i64,
    /// Where playback was left, if ever played.
    pub playback: Option<Playback>,
    /// Kept: never deleted automatically.
    pub kept: bool,
}

impl LibEntry {
    /// Whether it can be played now.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.state == "complete"
    }
}

/// Every item that is not evicted, newest first.
pub fn library(config: &seepd_core::Config) -> Result<Vec<LibEntry>> {
    let db = open_db(&edge_dir(config)?)?;
    let mut stmt = db.prepare(
        "SELECT i.id, i.title, i.kind, i.state, i.metadata, i.created_at,
                coalesce(sum(b.size), 0), coalesce(sum(b.have_bytes), 0),
                (SELECT name FROM item_blobs c WHERE c.item_id = i.id AND c.role = 'cover'
                 ORDER BY c.position LIMIT 1),
                p.position_secs, p.duration_secs, p.finished, p.updated_at, i.pinned
         FROM items i
         LEFT JOIN item_blobs b ON b.item_id = i.id
         LEFT JOIN playback p ON p.item_id = i.id
         WHERE i.state != 'evicted'
         GROUP BY i.id ORDER BY i.id DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        let meta: String = r.get(4)?;
        let state: String = r.get(3)?;
        let cover: Option<String> = r.get(8)?;
        let position: Option<f64> = r.get(9)?;
        Ok(LibEntry {
            id: r.get(0)?,
            title: r.get(1)?,
            kind: r.get(2)?,
            cover: cover
                .filter(|_| state == "complete")
                .map(|c| safe_file_name(&c)),
            state,
            meta: serde_json::from_str(&meta).unwrap_or_default(),
            created_at: r.get(5)?,
            kept: r.get::<_, i64>(13)? != 0,
            size: u64::try_from(r.get::<_, i64>(6)?).unwrap_or(0),
            have: u64::try_from(r.get::<_, i64>(7)?).unwrap_or(0),
            playback: match position {
                Some(position_secs) => Some(Playback {
                    position_secs,
                    duration_secs: r.get(10)?,
                    finished: r.get::<_, i64>(11)? != 0,
                    updated_at: r.get(12)?,
                }),
                None => None,
            },
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Records how far playback got. Ignores items that don't exist.
pub fn save_progress(
    config: &seepd_core::Config,
    item_id: i64,
    position_secs: f64,
    duration_secs: Option<f64>,
) -> Result<()> {
    let position = if position_secs.is_finite() {
        position_secs.max(0.0)
    } else {
        0.0
    };
    let duration = duration_secs.filter(|d| d.is_finite() && *d > 0.0);
    let finished = duration.is_some_and(|d| {
        position >= d * FINISHED_SHARE
            || (d > 10.0 * FINISHED_TAIL_SECS && d - position <= FINISHED_TAIL_SECS)
    });
    let db = open_db(&edge_dir(config)?)?;
    let now = governor::unix_now();
    let was_finished: bool = db
        .query_row(
            "SELECT finished FROM playback WHERE item_id = ?1",
            params![item_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .is_some_and(|f| f != 0);
    if finished && !was_finished {
        queue_watch_sync(&db, item_id, true)?;
    }
    db.execute(
        "INSERT INTO playback (item_id, position_secs, duration_secs, finished, updated_at)
         SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM items WHERE id = ?1)
         ON CONFLICT (item_id) DO UPDATE SET
           position_secs = excluded.position_secs,
           duration_secs = coalesce(excluded.duration_secs, duration_secs),
           finished = excluded.finished,
           updated_at = excluded.updated_at",
        params![item_id, position, duration, i64::from(finished), now],
    )?;
    db.execute(
        "UPDATE items SET last_played_at = ?2 WHERE id = ?1",
        params![item_id, now],
    )?;
    Ok(())
}

/// Marks an item watched (from the start next time) or not watched (and
/// forgets where it was left).
pub fn set_watched(config: &seepd_core::Config, item_id: i64, watched: bool) -> Result<()> {
    let db = open_db(&edge_dir(config)?)?;
    queue_watch_sync(&db, item_id, watched)?;
    if watched {
        db.execute(
            "INSERT INTO playback (item_id, position_secs, finished, updated_at)
             SELECT ?1, 0, 1, ?2 WHERE EXISTS (SELECT 1 FROM items WHERE id = ?1)
             ON CONFLICT (item_id) DO UPDATE SET position_secs = 0, finished = 1,
               updated_at = excluded.updated_at",
            params![item_id, governor::unix_now()],
        )?;
    } else {
        db.execute("DELETE FROM playback WHERE item_id = ?1", params![item_id])?;
    }
    Ok(())
}

/// Watched changes not yet passed to the hub.
pub fn pending_watch_sync(config: &seepd_core::Config) -> Result<u64> {
    let db = open_db(&edge_dir(config)?)?;
    let n: i64 = db.query_row("SELECT count(*) FROM watch_sync", [], |r| r.get(0))?;
    Ok(u64::try_from(n).unwrap_or(0))
}

/// Queues a watched change for the hub; the latest change per item wins.
fn queue_watch_sync(db: &Connection, item_id: i64, watched: bool) -> Result<()> {
    db.execute(
        "INSERT INTO watch_sync (item_id, watched)
         SELECT ?1, ?2 WHERE EXISTS (SELECT 1 FROM items WHERE id = ?1)
         ON CONFLICT (item_id) DO UPDATE SET watched = excluded.watched, attempts = 0,
           updated_at = unixepoch()",
        params![item_id, i64::from(watched)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pb(position: f64, duration: Option<f64>, finished: bool) -> Playback {
        Playback {
            position_secs: position,
            duration_secs: duration,
            finished,
            updated_at: 0,
        }
    }

    #[test]
    fn resume_points() {
        assert_eq!(pb(5.0, Some(100.0), false).resume_at(), None, "too early");
        assert_eq!(pb(50.0, Some(100.0), false).resume_at(), Some(50.0));
        assert_eq!(pb(50.0, Some(100.0), true).resume_at(), None, "finished");
        assert_eq!(pb(25.0, Some(100.0), false).percent(), Some(25));
        assert_eq!(pb(25.0, None, false).percent(), None);
        assert_eq!(pb(0.0, None, true).percent(), Some(100));
    }
}
