//! Shared hub state: database, blob store, peers, pairing, and per-edge rate
//! limits.
//!
//! Locks are plain `std::sync::Mutex`es held only for short, non-async
//! sections; nothing awaits while holding one.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use iroh_blobs::store::fs::FsStore;
use seepd_core::api::TaskInfo;
use seepd_core::{BlobRef, ByteSize, ItemMeta, Manifest, Rate};
use seepd_db::rusqlite::{Connection, OptionalExtension, Row, params};
use seepd_link::{Endpoint, EndpointId, PairTicket, TokenBucket};
use tokio::sync::Notify;

/// One item to publish; see [`Hub::publish`].
#[derive(Debug, Clone)]
pub struct Publish<'a> {
    /// The finished file.
    pub path: &'a Path,
    /// Item title.
    pub title: &'a str,
    /// Item kind; guessed from the file name if `None`.
    pub kind: Option<&'a str>,
    /// Shelving metadata.
    pub meta: ItemMeta,
    /// A small cover image to send along, if any.
    pub cover: Option<&'a Path>,
}

fn task_info(r: &Row<'_>) -> seepd_db::rusqlite::Result<TaskInfo> {
    let args: String = r.get(2)?;
    Ok(TaskInfo {
        id: r.get(0)?,
        module: r.get(1)?,
        args: serde_json::from_str(&args).unwrap_or_default(),
        profile: r.get(3)?,
        state: r.get(4)?,
        error: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

/// How long a pairing ticket stays valid.
pub const PAIR_TICKET_TTL: Duration = Duration::from_secs(10 * 60);

/// Burst allowance per edge. Small, so the hub never dumps a large chunk
/// into a slow link's queue at once.
const RATE_BURST: ByteSize = ByteSize(64 * 1024);

/// Rate used for an edge that has not announced one yet.
const DEFAULT_EDGE_RATE: Rate = Rate(350_000);

/// State shared by the control protocol, blob events, and the local API.
pub struct Hub {
    db: Mutex<Connection>,
    store: FsStore,
    endpoint: Endpoint,
    peers: RwLock<HashSet<EndpointId>>,
    pair_secrets: Mutex<HashMap<String, Instant>>,
    rates: Mutex<HashMap<EndpointId, TokenBucket>>,
    blob_conns: Mutex<HashMap<u64, EndpointId>>,
    feed_changed: Notify,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub")
            .field("node_id", &self.endpoint.id())
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding one of these locks leaves plain data behind, not
    // a broken invariant, so carrying on is safe.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Hub {
    /// Wraps already-opened resources and loads the peer list.
    pub fn new(db: Connection, store: FsStore, endpoint: Endpoint) -> Result<Self> {
        let peers = {
            let mut stmt = db.prepare("SELECT node_id FROM peers")?;
            let ids = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut peers = HashSet::new();
            for id in ids {
                let id = id?;
                peers.insert(
                    id.parse()
                        .with_context(|| format!("bad peer id {id:?} in database"))?,
                );
            }
            peers
        };
        Ok(Self {
            db: Mutex::new(db),
            store,
            endpoint,
            peers: RwLock::new(peers),
            pair_secrets: Mutex::new(HashMap::new()),
            rates: Mutex::new(HashMap::new()),
            blob_conns: Mutex::new(HashMap::new()),
            feed_changed: Notify::new(),
        })
    }

    /// This hub's endpoint ID.
    pub fn node_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    // ---- peers and pairing -------------------------------------------------

    /// Whether `id` belongs to a paired edge.
    pub fn is_peer(&self, id: &EndpointId) -> bool {
        self.peers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
    }

    /// Creates a one-time pairing ticket.
    pub fn create_pair_ticket(&self) -> Result<PairTicket> {
        let ticket = PairTicket::generate(self.endpoint.addr())?;
        let mut secrets = lock(&self.pair_secrets);
        let now = Instant::now();
        secrets.retain(|_, expires| *expires > now);
        secrets.insert(ticket.secret.clone(), now + PAIR_TICKET_TTL);
        Ok(ticket)
    }

    /// Redeems `secret` for edge `id`. Each secret works once.
    pub fn pair(&self, id: EndpointId, secret: &str, name: &str) -> Result<()> {
        let valid = lock(&self.pair_secrets)
            .remove(secret)
            .is_some_and(|expires| expires > Instant::now());
        if !valid {
            bail!("pairing code is invalid or expired");
        }
        lock(&self.db).execute(
            "INSERT INTO peers (node_id, name) VALUES (?1, ?2)
             ON CONFLICT (node_id) DO UPDATE SET name = excluded.name",
            params![id.to_string(), name],
        )?;
        self.peers
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id);
        tracing::info!(edge = %id.fmt_short(), name, "edge paired");
        Ok(())
    }

    // ---- rate limiting -----------------------------------------------------

    /// Sets the send rate for edge `id`.
    pub fn set_rate(&self, id: EndpointId, rate: Rate) {
        let now = Instant::now();
        lock(&self.rates)
            .entry(id)
            .and_modify(|b| b.set_rate(rate, now))
            .or_insert_with(|| TokenBucket::new(rate, RATE_BURST, now));
        tracing::debug!(edge = %id.fmt_short(), %rate, "rate set");
    }

    /// Records that blob connection `conn_id` belongs to edge `id`.
    pub(crate) fn blob_conn_opened(&self, conn_id: u64, id: EndpointId) {
        lock(&self.blob_conns).insert(conn_id, id);
    }

    /// Forgets a closed blob connection.
    pub(crate) fn blob_conn_closed(&self, conn_id: u64) {
        lock(&self.blob_conns).remove(&conn_id);
    }

    /// Reserves `bytes` against the sending edge's budget and returns how long
    /// to wait before sending them.
    pub(crate) fn reserve(&self, conn_id: u64, bytes: u64) -> Duration {
        let Some(id) = lock(&self.blob_conns).get(&conn_id).copied() else {
            // Unknown connection: it was never admitted, so don't delay it;
            // the access check already rejected it.
            return Duration::ZERO;
        };
        let now = Instant::now();
        lock(&self.rates)
            .entry(id)
            .or_insert_with(|| TokenBucket::new(DEFAULT_EDGE_RATE, RATE_BURST, now))
            .reserve(bytes, now)
    }

    // ---- content -----------------------------------------------------------

    /// Imports a local file as a new item and publishes it to the feed.
    pub async fn ingest_file(&self, path: &Path) -> Result<(i64, i64)> {
        let path =
            std::path::absolute(path).with_context(|| format!("resolving {}", path.display()))?;
        let meta = tokio::fs::metadata(&path)
            .await
            .with_context(|| format!("reading {}", path.display()))?;
        if !meta.is_file() {
            bail!("{} is not a regular file", path.display());
        }
        // "Episode 3.webm" is titled "Episode 3"; the blob keeps the full name.
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .context("path has no file name")?;
        let task_id = self.create_task("file", &[path.display().to_string()], None, "fetching")?;
        match self.publish_file(task_id, &path, &title, None).await {
            Ok(item_id) => Ok((task_id, item_id)),
            Err(err) => {
                self.set_task_state(task_id, "failed", Some(&format!("{err:#}")))?;
                Err(err)
            }
        }
    }

    /// Records a new task in `state` and returns its ID.
    pub fn create_task(
        &self,
        module: &str,
        args: &[String],
        profile: Option<&str>,
        state: &str,
    ) -> Result<i64> {
        let db = lock(&self.db);
        db.execute(
            "INSERT INTO tasks (module, args, profile, state) VALUES (?1, ?2, ?3, ?4)",
            params![module, serde_json::to_string(args)?, profile, state],
        )?;
        Ok(db.last_insert_rowid())
    }

    /// Moves a task to `state`, recording `error` if given.
    pub fn set_task_state(&self, task_id: i64, state: &str, error: Option<&str>) -> Result<()> {
        lock(&self.db).execute(
            "UPDATE tasks SET state = ?2, error = ?3, updated_at = unixepoch() WHERE id = ?1",
            params![task_id, state, error],
        )?;
        Ok(())
    }

    /// Marks tasks that were mid-flight when the hub last stopped as failed,
    /// so they don't look stuck forever. Returns how many.
    pub fn fail_interrupted(&self) -> Result<usize> {
        Ok(lock(&self.db).execute(
            "UPDATE tasks SET state = 'failed', error = 'interrupted by a hub restart; add it again',
             updated_at = unixepoch()
             WHERE state IN ('queued', 'fetching', 'transforming')",
            [],
        )?)
    }

    /// Recent tasks, newest first.
    pub fn tasks(&self, limit: u32) -> Result<Vec<TaskInfo>> {
        let db = lock(&self.db);
        let mut stmt = db.prepare_cached(
            "SELECT id, module, args, profile, state, error, updated_at
             FROM tasks ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], task_info)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Imports `path` into the blob store as task `task_id`'s item, publishes
    /// it to the feed, and marks the task ready. The store keeps its own
    /// copy, so `path` may be deleted afterwards. `kind` defaults to a guess
    /// from the file name.
    pub async fn publish_file(
        &self,
        task_id: i64,
        path: &Path,
        title: &str,
        kind: Option<&str>,
    ) -> Result<i64> {
        self.publish(
            task_id,
            Publish {
                path,
                title,
                kind,
                meta: ItemMeta::default(),
                cover: None,
            },
        )
        .await
    }

    /// Like [`Self::publish_file`], with shelving metadata and an optional
    /// cover image. Empty metadata is guessed from the title.
    pub async fn publish(&self, task_id: i64, item: Publish<'_>) -> Result<i64> {
        let Publish {
            path,
            title,
            kind,
            mut meta,
            cover,
        } = item;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .context("path has no file name")?;
        let size = tokio::fs::metadata(path).await?.len();
        let kind = kind.unwrap_or_else(|| seepd_core::manifest::kind_of_file_name(&name));
        if meta.collection.is_none() {
            let guessed = ItemMeta::guess(title, kind);
            meta = ItemMeta {
                summary: meta.summary.take(),
                duration_secs: meta.duration_secs,
                profile: meta.profile.take(),
                ..guessed
            };
        }
        let content = self
            .store
            .blobs()
            .add_path(path)
            .with_named_tag(format!("task/{task_id}"))
            .await
            .context("importing file into blob store")?;
        let mut blobs = vec![("file", name.clone(), content.hash.to_hex(), size)];
        if let Some(cover) = cover {
            match self.add_cover(task_id, cover).await {
                Ok(blob) => blobs.push(blob),
                Err(err) => tracing::warn!(task_id, "cover left out: {err:#}"),
            }
        }

        let item_id = {
            let mut db = lock(&self.db);
            let tx = db.transaction()?;
            tx.execute(
                "INSERT INTO items (task_id, title, kind, metadata) VALUES (?1, ?2, ?3, ?4)",
                params![task_id, title, kind, serde_json::to_string(&meta)?],
            )?;
            let item_id = tx.last_insert_rowid();
            for (position, (role, name, hash, size)) in blobs.iter().enumerate() {
                tx.execute(
                    "INSERT INTO item_blobs (item_id, position, role, name, hash, size)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        item_id,
                        i64::try_from(position)?,
                        role,
                        name,
                        hash,
                        i64::try_from(*size)?
                    ],
                )?;
            }
            tx.execute("INSERT INTO feed (item_id) VALUES (?1)", params![item_id])?;
            tx.execute(
                "UPDATE tasks SET state = 'ready', error = NULL, updated_at = unixepoch()
                 WHERE id = ?1",
                params![task_id],
            )?;
            tx.commit()?;
            item_id
        };

        tracing::info!(task_id, item_id, file = %name, size, "published");
        self.feed_changed.notify_waiters();
        Ok(item_id)
    }

    /// Imports a cover image as its own tagged blob.
    async fn add_cover(
        &self,
        task_id: i64,
        cover: &Path,
    ) -> Result<(&'static str, String, String, u64)> {
        let ext = cover
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "webp" | "avif" | "gif"))
            .context("cover is not a known image type")?;
        let size = tokio::fs::metadata(cover).await?.len();
        let content = self
            .store
            .blobs()
            .add_path(cover)
            .with_named_tag(format!("task/{task_id}/cover"))
            .await
            .context("importing cover into blob store")?;
        Ok(("cover", format!("cover.{ext}"), content.hash.to_hex(), size))
    }

    /// The module and module entry ID an item was fetched from, if it came
    /// from a module task.
    pub fn item_source(&self, item_id: i64) -> Result<Option<(String, String)>> {
        let row: Option<(String, String)> = lock(&self.db)
            .query_row(
                "SELECT t.module, t.args FROM items i JOIN tasks t ON t.id = i.task_id
                 WHERE i.id = ?1",
                params![item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(module, args)| {
            let args: Vec<String> = serde_json::from_str(&args).ok()?;
            if module == "file" {
                return None;
            }
            let entry = args.into_iter().next()?;
            Some((module, entry))
        }))
    }

    /// Tasks by ID, in the order asked; unknown IDs are skipped.
    pub fn tasks_by_id(&self, ids: &[i64]) -> Result<Vec<TaskInfo>> {
        let db = lock(&self.db);
        let mut stmt = db.prepare_cached(
            "SELECT id, module, args, profile, state, error, updated_at
             FROM tasks WHERE id = ?1",
        )?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let task = stmt.query_row(params![id], task_info).optional()?;
            out.extend(task);
        }
        Ok(out)
    }

    /// The tasks an earlier `Submit` with this edge's `request` ID created.
    pub fn edge_request(&self, edge: EndpointId, request: i64) -> Result<Option<Vec<i64>>> {
        let json: Option<String> = lock(&self.db)
            .query_row(
                "SELECT task_ids FROM edge_requests WHERE node_id = ?1 AND request_id = ?2",
                params![edge.to_string(), request],
                |r| r.get(0),
            )
            .optional()?;
        Ok(json.map(|j| serde_json::from_str(&j)).transpose()?)
    }

    /// Remembers what a `Submit` created, so a resend gets the same answer.
    pub fn record_edge_request(&self, edge: EndpointId, request: i64, ids: &[i64]) -> Result<()> {
        lock(&self.db).execute(
            "INSERT INTO edge_requests (node_id, request_id, task_ids) VALUES (?1, ?2, ?3)
             ON CONFLICT (node_id, request_id) DO UPDATE SET task_ids = excluded.task_ids,
               created_at = unixepoch()",
            params![edge.to_string(), request, serde_json::to_string(ids)?],
        )?;
        Ok(())
    }

    /// Returns up to `limit` feed entries after `after`, waiting up to `wait`
    /// for one to appear if there are none.
    pub async fn feed(&self, after: i64, limit: u32, wait: Duration) -> Result<Vec<Manifest>> {
        let changed = self.feed_changed.notified();
        tokio::pin!(changed);
        // Register interest before querying so a publish in between is not missed.
        changed.as_mut().enable();

        let entries = self.feed_now(after, limit)?;
        if !entries.is_empty() || wait.is_zero() {
            return Ok(entries);
        }
        let _ = tokio::time::timeout(wait, changed).await;
        self.feed_now(after, limit)
    }

    fn feed_now(&self, after: i64, limit: u32) -> Result<Vec<Manifest>> {
        let db = lock(&self.db);
        let mut items = db.prepare_cached(
            "SELECT f.cursor, i.id, i.title, i.kind, i.metadata, i.task_id
             FROM feed f JOIN items i ON i.id = f.item_id
             WHERE f.cursor > ?1 ORDER BY f.cursor LIMIT ?2",
        )?;
        let mut blobs = db.prepare_cached(
            "SELECT role, name, hash, size FROM item_blobs WHERE item_id = ?1 ORDER BY position",
        )?;
        let rows = items.query_map(params![after, limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (cursor, item_id, title, kind, meta, task_id) = row?;
            let blobs = blobs
                .query_map(params![item_id], |r| {
                    Ok(BlobRef {
                        role: r.get(0)?,
                        name: r.get(1)?,
                        hash: r.get(2)?,
                        size: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                    })
                })?
                .collect::<Result<_, _>>()?;
            out.push(Manifest {
                cursor,
                item_id,
                title,
                kind,
                blobs,
                meta: serde_json::from_str(&meta).unwrap_or_default(),
                task_id: Some(task_id),
            });
        }
        Ok(out)
    }

    /// Counts for the status page.
    pub fn counts(&self) -> Result<(u64, u64)> {
        let db = lock(&self.db);
        let peers: i64 = db.query_row("SELECT count(*) FROM peers", [], |r| r.get(0))?;
        let items: i64 = db.query_row("SELECT count(*) FROM items", [], |r| r.get(0))?;
        Ok((u64::try_from(peers)?, u64::try_from(items)?))
    }
}
