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
use seepd_core::{BlobRef, ByteSize, Manifest, Rate};
use seepd_db::rusqlite::{Connection, params};
use seepd_link::{Endpoint, EndpointId, PairTicket, TokenBucket};
use tokio::sync::Notify;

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
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .context("path has no file name")?;
        // "Episode 3.webm" is titled "Episode 3"; the blob keeps the full name.
        let title = path
            .file_stem()
            .map_or_else(|| name.clone(), |s| s.to_string_lossy().into_owned());
        let kind = seepd_core::manifest::kind_of_file_name(&name);
        let args = serde_json::to_string(&[path.display().to_string()])?;

        let task_id = {
            let db = lock(&self.db);
            db.execute(
                "INSERT INTO tasks (module, args, state) VALUES ('file', ?1, 'fetching')",
                params![args],
            )?;
            db.last_insert_rowid()
        };

        let imported = self
            .store
            .blobs()
            .add_path(&path)
            .with_named_tag(format!("task/{task_id}"))
            .await;
        let content = match imported {
            Ok(content) => content,
            Err(err) => {
                lock(&self.db).execute(
                    "UPDATE tasks SET state = 'failed', error = ?2, updated_at = unixepoch()
                     WHERE id = ?1",
                    params![task_id, err.to_string()],
                )?;
                return Err(err).context("importing file into blob store");
            }
        };

        let item_id = {
            let mut db = lock(&self.db);
            let tx = db.transaction()?;
            tx.execute(
                "INSERT INTO items (task_id, title, kind) VALUES (?1, ?2, ?3)",
                params![task_id, title, kind],
            )?;
            let item_id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO item_blobs (item_id, position, role, name, hash, size)
                 VALUES (?1, 0, 'file', ?2, ?3, ?4)",
                params![
                    item_id,
                    name,
                    content.hash.to_hex(),
                    i64::try_from(meta.len())?
                ],
            )?;
            tx.execute("INSERT INTO feed (item_id) VALUES (?1)", params![item_id])?;
            tx.execute(
                "UPDATE tasks SET state = 'ready', updated_at = unixepoch() WHERE id = ?1",
                params![task_id],
            )?;
            tx.commit()?;
            item_id
        };

        tracing::info!(task_id, item_id, file = %name, size = meta.len(), "file published");
        self.feed_changed.notify_waiters();
        Ok((task_id, item_id))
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
            "SELECT f.cursor, i.id, i.title, i.kind
             FROM feed f JOIN items i ON i.id = f.item_id
             WHERE f.cursor > ?1 ORDER BY f.cursor LIMIT ?2",
        )?;
        let mut blobs = db.prepare_cached(
            "SELECT role, name, hash, size FROM item_blobs WHERE item_id = ?1 ORDER BY position",
        )?;
        let rows = items.query_map(params![after, limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (cursor, item_id, title, kind): (i64, i64, String, String) = row?;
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
