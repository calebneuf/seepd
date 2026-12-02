//! Disk space: deleting items, keeping them, and deleting what's been
//! watched.
//!
//! A finished item lives in one place only: its folder in the library. The
//! blob store holds bytes while an item is arriving (for verified resume),
//! and its garbage collector drops them once the item is complete, since
//! nothing protects them any more (see [`in_flight_hashes`]). So deleting
//! an item is just deleting its folder, which the page can do directly.

use std::collections::HashSet;
use std::path::Path;

use anyhow::Result;
use iroh_blobs::Hash;
use seepd_core::Config;
use seepd_db::Connection;
use seepd_db::rusqlite::params;
use serde::Serialize;

use crate::{edge_dir, get_state, governor, open_db, set_state};

const KEY_DELETE_WATCHED: &str = "delete_watched_after_days";

/// Deleting watched items: `None` keeps everything; `Some(0)` deletes right
/// after watching; `Some(n)` deletes `n` days after.
pub fn delete_watched_after(config: &Config) -> Result<Option<u32>> {
    let db = open_db(&edge_dir(config)?)?;
    Ok(get_state(&db, KEY_DELETE_WATCHED)?.and_then(|s| s.parse().ok()))
}

/// Sets the policy for [`delete_watched_after`]. It applies to things
/// already watched, too.
pub fn set_delete_watched_after(config: &Config, days: Option<u32>) -> Result<()> {
    let db = open_db(&edge_dir(config)?)?;
    match days {
        Some(d) => set_state(&db, KEY_DELETE_WATCHED, &d.min(3650).to_string())?,
        None => {
            db.execute(
                "DELETE FROM sync_state WHERE key = ?1",
                params![KEY_DELETE_WATCHED],
            )?;
        }
    }
    Ok(())
}

/// Marks an item to keep (never deleted automatically) or not.
pub fn set_kept(config: &Config, item_id: i64, keep: bool) -> Result<()> {
    let db = open_db(&edge_dir(config)?)?;
    db.execute(
        "UPDATE items SET pinned = ?2 WHERE id = ?1",
        params![item_id, i64::from(keep)],
    )?;
    Ok(())
}

/// Deletes a finished item from this edge. Returns whether it existed and
/// was finished. Its files go at once when possible; if one is open (say, a
/// player still streaming it) the next sweep finishes the job.
pub fn delete_item(config: &Config, item_id: i64) -> Result<bool> {
    let dir = edge_dir(config)?;
    let db = open_db(&dir)?;
    let changed = db.execute(
        "UPDATE items SET state = 'evicted' WHERE id = ?1 AND state = 'complete'",
        params![item_id],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    db.execute("DELETE FROM playback WHERE item_id = ?1", params![item_id])?;
    remove_folder(&dir, item_id);
    tracing::info!(item_id, "deleted from the library");
    Ok(true)
}

fn remove_folder(dir: &Path, item_id: i64) {
    let folder = dir.join("library").join(item_id.to_string());
    match std::fs::remove_dir_all(&folder) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(folder = %folder.display(), "can't remove yet: {e}"),
    }
}

/// Finished items not kept, whose watching ended before `cutoff` (unix
/// time), or all watched ones if `cutoff` is `None`.
fn watched_ids(db: &Connection, cutoff: Option<i64>) -> Result<Vec<i64>> {
    let mut stmt = db.prepare(
        "SELECT i.id FROM items i JOIN playback p ON p.item_id = i.id
         WHERE i.state = 'complete' AND i.pinned = 0 AND p.finished = 1
           AND (?1 IS NULL OR p.updated_at <= ?1)",
    )?;
    let ids = stmt.query_map(params![cutoff], |r| r.get(0))?;
    Ok(ids.collect::<Result<_, _>>()?)
}

/// Deletes every watched item that isn't kept, now. Returns how many.
pub fn delete_watched_now(config: &Config) -> Result<usize> {
    let ids = watched_ids(&open_db(&edge_dir(config)?)?, None)?;
    let mut n = 0;
    for id in ids {
        n += usize::from(delete_item(config, id)?);
    }
    Ok(n)
}

/// Applies the delete-after-watching policy and finishes deletions that
/// couldn't complete earlier. Run periodically by the seeper. Returns how
/// many items it deleted.
pub fn sweep(config: &Config) -> Result<usize> {
    let dir = edge_dir(config)?;
    let db = open_db(&dir)?;
    let mut deleted = 0;
    if let Some(days) = get_state(&db, KEY_DELETE_WATCHED)?.and_then(|s| s.parse::<i64>().ok()) {
        let cutoff = governor::unix_now() - days * 86_400;
        for id in watched_ids(&db, Some(cutoff))? {
            deleted += usize::from(delete_item(config, id)?);
        }
    }
    // Forecasts and digests go stale: keep only the newest of each.
    let mut stmt = db.prepare(
        "SELECT i.id FROM items i
         WHERE i.state = 'complete' AND i.pinned = 0
           AND json_extract(i.metadata, '$.latest_only') = 1
           AND EXISTS (SELECT 1 FROM items j
                       WHERE j.state = 'complete' AND j.id > i.id
                         AND json_extract(j.metadata, '$.latest_only') = 1
                         AND json_extract(j.metadata, '$.collection')
                             IS json_extract(i.metadata, '$.collection')
                         AND json_extract(j.metadata, '$.series')
                             IS json_extract(i.metadata, '$.series'))",
    )?;
    let stale: Vec<i64> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    for id in stale {
        deleted += usize::from(delete_item(config, id)?);
    }

    // Folders a player held open when they were deleted.
    let mut stmt = db.prepare("SELECT id FROM items WHERE state = 'evicted'")?;
    let evicted: Vec<i64> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in evicted {
        if dir.join("library").join(id.to_string()).exists() {
            remove_folder(&dir, id);
        }
    }
    Ok(deleted)
}

/// How the edge's disk is used.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StorageSummary {
    /// Finished items in the library.
    pub items: u64,
    /// Their size.
    pub bytes: u64,
    /// Of those, watched to the end.
    pub watched_items: u64,
    /// Their size.
    pub watched_bytes: u64,
    /// Items kept from automatic deletion.
    pub kept_items: u64,
    /// Bytes still to arrive for items on the way.
    pub incoming_bytes: u64,
}

/// Sizes for the settings page.
pub fn storage_summary(config: &Config) -> Result<StorageSummary> {
    let db = open_db(&edge_dir(config)?)?;
    let n = |v: i64| u64::try_from(v).unwrap_or(0);
    let (items, bytes, watched_items, watched_bytes, kept_items, incoming_bytes) = db.query_row(
        "SELECT
           count(*) FILTER (WHERE i.state = 'complete'),
           coalesce(sum(s.size) FILTER (WHERE i.state = 'complete'), 0),
           count(*) FILTER (WHERE i.state = 'complete' AND p.finished = 1),
           coalesce(sum(s.size) FILTER (WHERE i.state = 'complete' AND p.finished = 1), 0),
           count(*) FILTER (WHERE i.state = 'complete' AND i.pinned = 1),
           coalesce(sum(s.size - s.have) FILTER (WHERE i.state IN ('pending', 'seeping')), 0)
         FROM items i
         JOIN (SELECT item_id, sum(size) AS size, sum(have_bytes) AS have
               FROM item_blobs GROUP BY item_id) s ON s.item_id = i.id
         LEFT JOIN playback p ON p.item_id = i.id",
        [],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
            ))
        },
    )?;
    Ok(StorageSummary {
        items: n(items),
        bytes: n(bytes),
        watched_items: n(watched_items),
        watched_bytes: n(watched_bytes),
        kept_items: n(kept_items),
        incoming_bytes: n(incoming_bytes),
    })
}

/// Hashes the blob store must keep: those of items still arriving. Called
/// by the store's garbage collector; everything else (finished items, whose
/// bytes now live in the library) is dropped.
pub(crate) fn in_flight_hashes(dir: &Path) -> Result<HashSet<Hash>> {
    let db = open_db(dir)?;
    let mut stmt = db.prepare(
        "SELECT DISTINCT b.hash FROM item_blobs b JOIN items i ON i.id = b.item_id
         WHERE i.state IN ('pending', 'seeping')",
    )?;
    let hashes = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = HashSet::new();
    for h in hashes {
        out.insert(h?.parse()?);
    }
    Ok(out)
}
