//! Picking things for the hub to fetch, from the edge.
//!
//! Two paths, both safe for the page to use while the seeper runs:
//!
//! - **Browsing** is interactive, so it asks the hub directly over the
//!   seeper's open control connection ([`HubLink`]). Each call is one small
//!   request on its own QUIC stream; it never touches blob transfers. The
//!   answers are cached, so the page can still show them when the link is
//!   down.
//! - **Queueing** is durable: a pick is written to the `requests` table and
//!   the seeper delivers it whenever the hub is reachable, so picking works
//!   offline too. Each request carries its own ID, and the hub answers a
//!   resend with the tasks it already made.

use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Result, bail};
use iroh::endpoint::Connection;
use seepd_core::api::{Catalog, Entry, TaskInfo};
use seepd_core::{Config, TaskSpec};
use seepd_db::Connection as Db;
use seepd_db::rusqlite::{OptionalExtension, params};
use seepd_link::proto::{self, Request, Response};
use serde::Serialize;
use tokio::sync::Notify;

use crate::{edge_dir, get_state, open_db, set_state};

const KEY_CATALOG: &str = "hub_catalog";
const KEY_LAST_REQUEST: &str = "last_request_id";

/// A request number never used before on this edge. The hub remembers
/// numbers to spot resends, so they must not repeat, even after the list is
/// cleared (SQLite reuses row IDs). Starting from the clock also skips any
/// numbers older versions handed out before the counter existed.
fn next_request_id(db: &Db) -> Result<i64> {
    let last: i64 = get_state(db, KEY_LAST_REQUEST)?
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let highest: i64 = db.query_row("SELECT coalesce(max(id), 0) FROM requests", [], |r| {
        r.get(0)
    })?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX / 2));
    let id = last.max(highest).max(now_ms) + 1;
    set_state(db, KEY_LAST_REQUEST, &id.to_string())?;
    Ok(id)
}

/// Hub task states after which nothing more will happen.
const FINAL_HUB_STATES: &[&str] = &["ready", "failed", "cancelled"];

/// A handle on the seeper's connection to the hub, for the page.
///
/// Cheap to clone. Until a seeper using it connects (or when the link is
/// down), calls fail fast with "not connected".
#[derive(Clone, Default)]
pub struct HubLink(Arc<Inner>);

#[derive(Default)]
struct Inner {
    conn: Mutex<Option<Connection>>,
    wake: Notify,
}

impl std::fmt::Debug for HubLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubLink")
            .field("connected", &self.is_connected())
            .finish()
    }
}

impl HubLink {
    /// A link no seeper has connected yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the seeper has a live control connection right now.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.conn().is_some()
    }

    /// Asks the seeper to deliver queued requests now rather than at its
    /// next check.
    pub fn wake(&self) {
        self.0.wake.notify_one();
    }

    pub(crate) async fn woken(&self) {
        self.0.wake.notified().await;
    }

    pub(crate) fn set(&self, conn: Option<Connection>) {
        *self.0.conn.lock().unwrap_or_else(PoisonError::into_inner) = conn;
    }

    fn conn(&self) -> Option<Connection> {
        self.0
            .conn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn call(&self, request: &Request) -> Result<Response> {
        let Some(conn) = self.conn() else {
            bail!("not connected to the hub right now");
        };
        match proto::call_raw(&conn, request).await? {
            Response::Error { message } => bail!("{}", explain_refusal(&message)),
            other => Ok(other),
        }
    }

    /// The hub's modules and profiles, and caches them for offline use.
    pub async fn catalog(&self, config: &Config) -> Result<Catalog> {
        let Response::Catalog { catalog } = self.call(&Request::Catalog).await? else {
            bail!("unexpected reply from the hub");
        };
        let config = config.clone();
        let json = serde_json::to_string(&catalog)?;
        tokio::task::spawn_blocking(move || {
            set_state(&open_db(&edge_dir(&config)?)?, KEY_CATALOG, &json)
        })
        .await??;
        Ok(catalog)
    }

    /// Lists what `module` offers on the hub, and caches the answer.
    pub async fn browse(
        &self,
        config: &Config,
        module: &str,
        query: Option<&str>,
        limit: u32,
    ) -> Result<Vec<Entry>> {
        let query = query.map(str::trim).filter(|q| !q.is_empty());
        let request = Request::Browse {
            module: module.to_owned(),
            query: query.map(str::to_owned),
            limit,
        };
        let Response::Entries { entries } = self.call(&request).await? else {
            bail!("unexpected reply from the hub");
        };
        let config = config.clone();
        let (module, query) = (module.to_owned(), query.unwrap_or("").to_owned());
        let json = serde_json::to_string(&entries)?;
        tokio::task::spawn_blocking(move || -> Result<()> {
            open_db(&edge_dir(&config)?)?.execute(
                "INSERT INTO browse_cache (module, query, entries, fetched_at)
                 VALUES (?1, ?2, ?3, unixepoch())
                 ON CONFLICT (module, query) DO UPDATE SET
                   entries = excluded.entries, fetched_at = excluded.fetched_at",
                params![module, query, json],
            )?;
            Ok(())
        })
        .await??;
        Ok(entries)
    }
}

/// Old hubs don't know the newer requests; say that plainly.
fn explain_refusal(message: &str) -> String {
    if message.starts_with("bad request") {
        "the hub doesn't understand this request; update seepd on the hub".to_owned()
    } else {
        message.to_owned()
    }
}

/// The hub's catalog as last seen, if ever.
pub fn cached_catalog(config: &Config) -> Result<Option<Catalog>> {
    let db = open_db(&edge_dir(config)?)?;
    Ok(get_state(&db, KEY_CATALOG)?.and_then(|s| serde_json::from_str(&s).ok()))
}

/// The last answer to a browse, with the unix time it was fetched.
pub fn cached_browse(
    config: &Config,
    module: &str,
    query: Option<&str>,
) -> Result<Option<(Vec<Entry>, i64)>> {
    let query = query.map(str::trim).unwrap_or("");
    let db = open_db(&edge_dir(config)?)?;
    let row: Option<(String, i64)> = db
        .query_row(
            "SELECT entries, fetched_at FROM browse_cache WHERE module = ?1 AND query = ?2",
            params![module, query],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.and_then(|(json, at)| serde_json::from_str(&json).ok().map(|e| (e, at))))
}

/// Something picked on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRequest {
    /// Module name on the hub.
    pub module: String,
    /// The module's ID for the entry.
    pub entry_id: String,
    /// Title, for showing before anything arrives.
    pub title: String,
    /// `video`, `audio`, ...
    pub kind: String,
    /// Series, channel, or feed.
    pub group: Option<String>,
    /// Profile; `None` for the module's default, `none` for the original.
    pub profile: Option<String>,
    /// Estimated bytes to seep, if known.
    pub estimate_bytes: Option<u64>,
}

/// What [`queue`] did with one pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queued {
    /// New request with this ID.
    Added(i64),
    /// Already asked for (request ID); not queued twice.
    Already(i64),
}

/// Records picks for the seeper to deliver. Asking again for something
/// still on its way is a no-op.
pub fn queue(config: &Config, picks: &[NewRequest]) -> Result<Vec<Queued>> {
    let mut db = open_db(&edge_dir(config)?)?;
    let tx = db.transaction()?;
    let mut out = Vec::with_capacity(picks.len());
    for pick in picks {
        let existing: Option<i64> = tx
            .query_row(
                "SELECT id FROM requests
                 WHERE module = ?1 AND entry_id = ?2 AND state != 'refused'
                   AND coalesce(hub_state, '') NOT IN ('failed', 'cancelled')
                 ORDER BY id DESC LIMIT 1",
                params![pick.module, pick.entry_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            out.push(Queued::Already(id));
            continue;
        }
        let id = next_request_id(&tx)?;
        tx.execute(
            "INSERT INTO requests (id, module, entry_id, title, kind, grp, profile, estimate_bytes)
             VALUES (?8, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                pick.module,
                pick.entry_id,
                pick.title,
                pick.kind,
                pick.group,
                pick.profile,
                pick.estimate_bytes.map(i64::try_from).transpose()?,
                id
            ],
        )?;
        out.push(Queued::Added(id));
    }
    tx.commit()?;
    Ok(out)
}

/// One request and how far it got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestStatus {
    /// Edge request ID.
    pub id: i64,
    /// Module name.
    pub module: String,
    /// The module's ID for the entry.
    pub entry_id: String,
    /// Title.
    pub title: String,
    /// `video`, `audio`, ...
    pub kind: String,
    /// Series, channel, or feed.
    pub group: Option<String>,
    /// Profile asked for.
    pub profile: Option<String>,
    /// Estimated bytes, if known.
    pub estimate_bytes: Option<u64>,
    /// `queued` (not yet delivered), `sent`, or `refused`.
    pub state: String,
    /// The hub's task, once delivered.
    pub hub_task_id: Option<i64>,
    /// The task's state on the hub, as last checked.
    pub hub_state: Option<String>,
    /// Why it was refused or failed.
    pub error: Option<String>,
    /// Unix time it was picked.
    pub created_at: i64,
    /// Unix time of the last change.
    pub updated_at: i64,
    /// What it became on this edge, once the hub published it.
    pub item: Option<ArrivedItem>,
}

/// The edge's own copy of a requested item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArrivedItem {
    /// Edge item ID.
    pub id: i64,
    /// `pending`, `seeping`, `complete`, or `evicted`.
    pub state: String,
    /// Total bytes.
    pub size: u64,
    /// Bytes here so far.
    pub have: u64,
}

impl RequestStatus {
    /// Whether nothing more will happen to it.
    #[must_use]
    pub fn is_settled(&self) -> bool {
        self.state == "refused"
            || self
                .hub_state
                .as_deref()
                .is_some_and(|s| FINAL_HUB_STATES.contains(&s))
    }
}

/// Requests, newest first.
pub fn requests(config: &Config, limit: u32) -> Result<Vec<RequestStatus>> {
    let db = open_db(&edge_dir(config)?)?;
    let mut stmt = db.prepare(
        "SELECT id, module, entry_id, title, kind, grp, profile, estimate_bytes, state,
                hub_task_id, hub_state, error, created_at, updated_at
         FROM requests ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |r| {
        Ok(RequestStatus {
            id: r.get(0)?,
            module: r.get(1)?,
            entry_id: r.get(2)?,
            title: r.get(3)?,
            kind: r.get(4)?,
            group: r.get(5)?,
            profile: r.get(6)?,
            estimate_bytes: r
                .get::<_, Option<i64>>(7)?
                .and_then(|n| u64::try_from(n).ok()),
            state: r.get(8)?,
            hub_task_id: r.get(9)?,
            hub_state: r.get(10)?,
            error: r.get(11)?,
            created_at: r.get(12)?,
            updated_at: r.get(13)?,
            item: None,
        })
    })?;
    let mut out: Vec<RequestStatus> = rows.collect::<Result<_, _>>()?;
    // Match each sent request to the item it produced: by hub task, or by
    // title for items recorded before hubs said which task made them.
    let mut find = db.prepare(
        "SELECT i.id, i.state, coalesce(sum(b.size), 0), coalesce(sum(b.have_bytes), 0)
         FROM items i LEFT JOIN item_blobs b ON b.item_id = i.id
         WHERE i.id = (SELECT it.id FROM items it
                       WHERE it.hub_task_id = ?1 OR (it.hub_task_id IS NULL AND it.title = ?2)
                       ORDER BY (it.hub_task_id = ?1) DESC, it.id DESC LIMIT 1)
         GROUP BY i.id",
    )?;
    for r in out.iter_mut().filter(|r| r.hub_task_id.is_some()) {
        r.item = find
            .query_row(params![r.hub_task_id, r.title], |row| {
                Ok(ArrivedItem {
                    id: row.get(0)?,
                    state: row.get(1)?,
                    size: u64::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
                    have: u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                })
            })
            .optional()?;
    }
    Ok(out)
}

/// Removes a request that hasn't reached the hub yet, or one that is
/// settled (to tidy the list). Returns whether anything was removed.
pub fn forget_request(config: &Config, id: i64) -> Result<bool> {
    let db = open_db(&edge_dir(config)?)?;
    let removed = db.execute(
        "DELETE FROM requests WHERE id = ?1 AND (state IN ('queued', 'refused')
           OR hub_state IN ('ready', 'failed', 'cancelled'))",
        params![id],
    )?;
    Ok(removed > 0)
}

/// Removes every settled request.
pub fn forget_settled_requests(config: &Config) -> Result<usize> {
    let db = open_db(&edge_dir(config)?)?;
    Ok(db.execute(
        "DELETE FROM requests WHERE state = 'refused'
           OR hub_state IN ('ready', 'failed', 'cancelled')",
        [],
    )?)
}

/// Sends a refused or failed request again, as a new one.
pub fn retry_request(config: &Config, id: i64) -> Result<bool> {
    let db = open_db(&edge_dir(config)?)?;
    let changed = db.execute(
        "UPDATE requests SET state = 'queued', hub_task_id = NULL, hub_state = NULL,
           error = NULL, updated_at = unixepoch()
         WHERE id = ?1 AND (state = 'refused' OR hub_state IN ('failed', 'cancelled'))",
        params![id],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    // A new number, so the hub doesn't answer with the failed task again.
    let new_id = next_request_id(&db)?;
    db.execute(
        "UPDATE requests SET id = ?2 WHERE id = ?1",
        params![id, new_id],
    )?;
    Ok(true)
}

// ---- seeper side -----------------------------------------------------------

/// A request waiting to be delivered.
pub(crate) struct Outgoing {
    pub(crate) id: i64,
    pub(crate) spec: TaskSpec,
}

pub(crate) fn outgoing(db: &Db) -> Result<Vec<Outgoing>> {
    let mut stmt = db.prepare_cached(
        "SELECT id, module, entry_id, profile FROM requests WHERE state = 'queued' ORDER BY id LIMIT 50",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Outgoing {
            id: r.get(0)?,
            spec: TaskSpec {
                module: r.get(1)?,
                args: vec![r.get(2)?],
                profile: r.get(3)?,
                priority: seepd_core::Priority::default(),
                budget: None,
            },
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn mark_sent(db: &Db, id: i64, task_id: Option<i64>) -> Result<()> {
    db.execute(
        "UPDATE requests SET state = 'sent', hub_task_id = ?2, hub_state = 'queued',
           error = NULL, updated_at = unixepoch() WHERE id = ?1",
        params![id, task_id],
    )?;
    Ok(())
}

pub(crate) fn mark_refused(db: &Db, id: i64, message: &str) -> Result<()> {
    db.execute(
        "UPDATE requests SET state = 'refused', error = ?2, updated_at = unixepoch()
         WHERE id = ?1",
        params![id, explain_refusal(message)],
    )?;
    Ok(())
}

/// Hub task IDs whose outcome is still open.
pub(crate) fn open_tasks(db: &Db) -> Result<Vec<i64>> {
    let mut stmt = db.prepare_cached(
        "SELECT hub_task_id FROM requests
         WHERE state = 'sent' AND hub_task_id IS NOT NULL
           AND coalesce(hub_state, '') NOT IN ('ready', 'failed', 'cancelled')
         ORDER BY id LIMIT 200",
    )?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn update_tasks(db: &Db, tasks: &[TaskInfo]) -> Result<()> {
    for t in tasks {
        db.execute(
            "UPDATE requests SET hub_state = ?2, error = ?3, updated_at = unixepoch()
             WHERE hub_task_id = ?1 AND state = 'sent'
               AND (coalesce(hub_state, '') != ?2 OR coalesce(error, '') != coalesce(?3, ''))",
            params![t.id, t.state, t.error],
        )?;
    }
    Ok(())
}

/// Give up on a watched change after this many refusals.
const WATCH_SYNC_ATTEMPTS: i64 = 10;

/// Sends queued watched changes to the hub.
async fn deliver_watched(edge: &crate::Edge, control: &Connection) -> Result<()> {
    let pending: Vec<(i64, i64, bool, i64)> = {
        let db = edge.db();
        let mut stmt = db.prepare_cached(
            "SELECT w.item_id, i.hub_item_id, w.watched, w.attempts
             FROM watch_sync w JOIN items i ON i.id = w.item_id ORDER BY w.updated_at LIMIT 50",
        )?;
        stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?
    };
    for (item_id, hub_item_id, watched, attempts) in pending {
        let reply = proto::call_raw(
            control,
            &Request::Watched {
                item_id: hub_item_id,
                watched,
            },
        )
        .await?;
        let db = edge.db();
        match reply {
            Response::Ok => {
                // Only if it didn't change again meanwhile.
                db.execute(
                    "DELETE FROM watch_sync WHERE item_id = ?1 AND watched = ?2",
                    params![item_id, i64::from(watched)],
                )?;
            }
            Response::Error { message }
                if message.starts_with("bad request") || attempts + 1 >= WATCH_SYNC_ATTEMPTS =>
            {
                tracing::warn!(item_id, "giving up passing on watched status: {message}");
                db.execute(
                    "DELETE FROM watch_sync WHERE item_id = ?1",
                    params![item_id],
                )?;
            }
            Response::Error { message } => {
                tracing::debug!(
                    item_id,
                    "hub couldn't pass on watched status yet: {message}"
                );
                db.execute(
                    "UPDATE watch_sync SET attempts = attempts + 1 WHERE item_id = ?1",
                    params![item_id],
                )?;
            }
            _ => bail!("unexpected reply to watched"),
        }
    }
    Ok(())
}

/// The seeper's delivery step: send what's queued, then refresh open tasks
/// if `poll_tasks`. Transport errors end the session; refusals are recorded.
pub(crate) async fn deliver(
    edge: &crate::Edge,
    control: &Connection,
    poll_tasks: bool,
) -> Result<()> {
    let pending = outgoing(&edge.db())?;
    for req in pending {
        let reply = proto::call_raw(
            control,
            &Request::Submit {
                request: req.id,
                spec: req.spec.clone(),
            },
        )
        .await?;
        match reply {
            Response::Submitted { task_ids } => {
                mark_sent(&edge.db(), req.id, task_ids.first().copied())?;
                tracing::info!(request = req.id, module = %req.spec.module, "request delivered");
            }
            Response::Error { message } => {
                tracing::warn!(request = req.id, "hub refused request: {message}");
                mark_refused(&edge.db(), req.id, &message)?;
            }
            _ => bail!("unexpected reply to a submit"),
        }
    }
    deliver_watched(edge, control).await?;
    if poll_tasks {
        let ids = open_tasks(&edge.db())?;
        if !ids.is_empty() {
            match proto::call_raw(control, &Request::Tasks { ids }).await? {
                Response::Tasks { tasks } => update_tasks(&edge.db(), &tasks)?,
                Response::Error { message } => {
                    tracing::debug!("hub can't report task states: {message}");
                }
                _ => bail!("unexpected reply to a task query"),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(id: &str) -> NewRequest {
        NewRequest {
            module: "m".into(),
            entry_id: id.into(),
            title: id.into(),
            kind: "video".into(),
            group: None,
            profile: None,
            estimate_bytes: None,
        }
    }

    #[test]
    fn request_numbers_never_repeat_after_clearing() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.general.data_dir = tmp.path().to_path_buf();
        let Queued::Added(first) = queue(&config, &[pick("a")]).unwrap()[0] else {
            panic!("not added");
        };
        // Clear the list completely, as "Remove" and "Clear finished" can.
        open_db(&edge_dir(&config).unwrap())
            .unwrap()
            .execute("DELETE FROM requests", [])
            .unwrap();
        let Queued::Added(second) = queue(&config, &[pick("b")]).unwrap()[0] else {
            panic!("not added");
        };
        assert!(second > first, "{second} must not reuse {first}");
        assert_eq!(requests(&config, 10).unwrap()[0].id, second);
    }
}
