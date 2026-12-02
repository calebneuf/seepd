//! The edge role: seeps content from the hub over a slow link and keeps it
//! in a local library.
//!
//! Lifecycle: [`pair`] once with a ticket from the hub, then [`run`] the
//! seeper. [`status`], [`pause`], and [`resume`] work through the database,
//! so they are safe to call from another process while the seeper runs.

mod governor;
mod library;
mod names;
mod requests;
mod seeper;
mod storage;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use iroh_blobs::store::fs::FsStore;
use seepd_core::Config;
use seepd_db::Connection;
use seepd_db::rusqlite::{OptionalExtension, params};
use seepd_link::proto::{self, Request};
use seepd_link::{CONTROL_ALPN, Endpoint, EndpointAddr, PairTicket};
use serde::{Deserialize, Serialize};

pub use library::{LibEntry, Playback, library, pending_watch_sync, save_progress, set_watched};
pub use names::safe_file_name;
pub use requests::{
    ArrivedItem, HubLink, NewRequest, Queued, RequestStatus, cached_browse, cached_catalog,
    forget_request, forget_settled_requests, queue, requests, retry_request,
};
pub use storage::{
    StorageSummary, delete_item, delete_watched_after, delete_watched_now,
    set_delete_watched_after, set_kept, storage_summary,
};

/// Database migrations, oldest first. Append only.
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_library.sql"),
    include_str!("../migrations/0003_storage.sql"),
    include_str!("../migrations/0004_watch_sync.sql"),
    include_str!("../migrations/0005_item_task.sql"),
];

/// How often the blob store drops bytes of items that have finished (they
/// live in the library by then).
const GC_EVERY: Duration = Duration::from_secs(60);

/// Garbage collection for the blob store that keeps only items still
/// arriving. If the database can't be read, the run is skipped rather than
/// risking an in-flight download.
fn gc_config(dir: PathBuf) -> iroh_blobs::store::GcConfig {
    use iroh_blobs::store::{ProtectCb, ProtectOutcome};
    let protect: ProtectCb = std::sync::Arc::new(move |live| {
        let dir = dir.clone();
        Box::pin(async move {
            match tokio::task::spawn_blocking(move || storage::in_flight_hashes(&dir)).await {
                Ok(Ok(hashes)) => {
                    live.extend(hashes);
                    ProtectOutcome::Continue
                }
                Ok(Err(e)) => {
                    tracing::warn!("blob clean-up skipped: {e:#}");
                    ProtectOutcome::Abort
                }
                Err(e) => {
                    tracing::warn!("blob clean-up skipped: {e}");
                    ProtectOutcome::Abort
                }
            }
        })
    });
    iroh_blobs::store::GcConfig {
        interval: GC_EVERY,
        add_protected: Some(protect),
    }
}

/// The edge's directory inside the data dir.
pub const DIR: &str = "edge";

const KEY_HUB_ADDR: &str = "hub_addr";
const KEY_FEED_CURSOR: &str = "feed_cursor";
const KEY_PAUSED_UNTIL: &str = "paused_until";
const KEY_LINK_STATS: &str = "link_stats";

/// `paused_until` value meaning "until resumed".
pub const PAUSED_INDEFINITELY: i64 = i64::MAX;

fn edge_dir(config: &Config) -> Result<PathBuf> {
    // Absolute, because the blob store's export refuses relative targets and
    // the config usually holds a relative data_dir.
    let dir = std::path::absolute(config.general.data_dir.join(DIR))?;
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("creating data directory {}", dir.display()))?;
    Ok(dir)
}

fn open_db(dir: &Path) -> Result<Connection> {
    seepd_db::open(&dir.join("edge.db"), MIGRATIONS).context("opening edge database")
}

async fn bind_endpoint(config: &Config, dir: &Path) -> Result<Endpoint> {
    let key = seepd_link::identity::load_or_create(&dir.join("node.key"))?;
    seepd_link::bind(&config.link, key).await
}

fn get_state(db: &Connection, key: &str) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT value FROM sync_state WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?)
}

fn set_state(db: &Connection, key: &str, value: &str) -> Result<()> {
    db.execute(
        "INSERT INTO sync_state (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Reads a web-page setting (password hash, session key). `None` if unset.
pub fn ui_setting(config: &Config, key: &str) -> Result<Option<String>> {
    get_state(&open_db(&edge_dir(config)?)?, &format!("ui.{key}"))
}

/// Writes several web-page settings at once (`None` deletes), atomically.
pub fn set_ui_settings(config: &Config, values: &[(&str, Option<&str>)]) -> Result<()> {
    let mut db = open_db(&edge_dir(config)?)?;
    let tx = db.transaction()?;
    for (key, value) in values {
        let key = format!("ui.{key}");
        match value {
            Some(v) => set_state(&tx, &key, v)?,
            None => {
                tx.execute("DELETE FROM sync_state WHERE key = ?1", params![key])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// Pairs this edge with the hub named in `ticket`.
pub async fn pair(config: &Config, ticket: &PairTicket, name: &str) -> Result<()> {
    let dir = edge_dir(config)?;
    let db = open_db(&dir)?;
    let endpoint = bind_endpoint(config, &dir).await?;

    let result = async {
        let conn = endpoint
            .connect(ticket.hub.clone(), CONTROL_ALPN)
            .await
            .context("connecting to hub")?;
        proto::call(
            &conn,
            &Request::Pair {
                secret: ticket.secret.clone(),
                name: name.to_owned(),
            },
        )
        .await?;
        conn.close(0u8.into(), b"paired");
        anyhow::Ok(())
    }
    .await;
    endpoint.close().await;
    result?;

    let previous: Option<EndpointAddr> = get_state(&db, KEY_HUB_ADDR)?
        .map(|s| serde_json::from_str(&s))
        .transpose()?;
    if previous.is_some_and(|p| p.id != ticket.hub.id) {
        // A different hub has its own feed numbering.
        db.execute(
            "DELETE FROM sync_state WHERE key = ?1",
            params![KEY_FEED_CURSOR],
        )?;
    }
    set_state(&db, KEY_HUB_ADDR, &serde_json::to_string(&ticket.hub)?)?;
    tracing::info!(hub = %ticket.hub.id.fmt_short(), "paired with hub");
    Ok(())
}

/// Runs the seeper until `shutdown` completes.
pub async fn run(config: &Config, shutdown: impl Future<Output = ()>) -> Result<()> {
    run_with_link(config, HubLink::new(), shutdown).await
}

/// Like [`run`], sharing the control connection through `link` so the page
/// can browse the hub and wake request delivery.
pub async fn run_with_link(
    config: &Config,
    link: HubLink,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let edge = Edge::open(config, link).await?;
    tracing::info!(
        node_id = %edge.endpoint.id(),
        max_rate = %config.edge.max_rate,
        library = %edge.library.display(),
        "edge ready"
    );
    edge.seep_until(shutdown).await;
    edge.close().await
}

/// Pauses seeping, for `duration` or until [`resume`]. Takes effect within
/// one governor tick (default 2 s). Returns the unix time it ends, or
/// [`PAUSED_INDEFINITELY`].
pub fn pause(config: &Config, duration: Option<Duration>) -> Result<i64> {
    let until = match duration {
        Some(d) => governor::unix_now().saturating_add(i64::try_from(d.as_secs())?),
        None => PAUSED_INDEFINITELY,
    };
    let db = open_db(&edge_dir(config)?)?;
    set_state(&db, KEY_PAUSED_UNTIL, &until.to_string())?;
    Ok(until)
}

/// Ends a pause.
pub fn resume(config: &Config) -> Result<()> {
    let db = open_db(&edge_dir(config)?)?;
    db.execute(
        "DELETE FROM sync_state WHERE key = ?1",
        params![KEY_PAUSED_UNTIL],
    )?;
    Ok(())
}

/// Live link numbers, published by the running seeper every tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkStats {
    /// `seeping`, `idle`, or `paused`.
    pub state: String,
    /// Rate the hub is currently allowed to send at (bits/s).
    pub rate_bps: u64,
    /// Cap from config and schedule before adaptive yield (bits/s).
    pub ceiling_bps: u64,
    /// Measured receive rate, smoothed (bits/s).
    pub throughput_bps: u64,
    /// Latest round-trip probe, if probing.
    pub rtt_ms: Option<u64>,
    /// Lowest recent round trip: the empty-queue baseline.
    pub base_rtt_ms: Option<u64>,
    /// Unix time of this sample; old samples mean the seeper is not running.
    pub updated_at: i64,
    /// Why the hub can't be reached, when `state` is `offline`.
    #[serde(default)]
    pub error: Option<String>,
    /// Recent receive rate for a graph, kbit/s, oldest first, one sample
    /// every `sample_secs`.
    #[serde(default)]
    pub history_kbps: Vec<u32>,
    /// Seconds between `history_kbps` samples.
    #[serde(default)]
    pub sample_secs: u32,
    /// Mean receive rate over recent transferring time (bits/s); steadier
    /// than `throughput_bps` for arrival estimates. 0 if unknown.
    #[serde(default)]
    pub average_bps: u64,
}

impl LinkStats {
    /// Whether the seeper published this recently enough to trust.
    #[must_use]
    pub fn is_fresh(&self, now_unix: i64) -> bool {
        now_unix.saturating_sub(self.updated_at) <= 15
    }

    /// The rate to estimate arrival times with: the recent average, or the
    /// current rate until there is one.
    #[must_use]
    pub fn estimate_bps(&self) -> u64 {
        if self.average_bps > 0 {
            self.average_bps
        } else {
            self.throughput_bps
        }
    }
}

/// One item's progress, as stored on the edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemStatus {
    /// Edge-local item ID.
    pub id: i64,
    /// Title from the hub.
    pub title: String,
    /// `file`, `video`, `audio`, `article`, ...
    pub kind: String,
    /// `pending`, `seeping`, `complete`, or `evicted`.
    pub state: String,
    /// Total bytes.
    pub size: u64,
    /// Verified bytes on disk.
    pub have: u64,
    /// Unix time the first byte was asked for, once seeping has begun.
    pub started_at: Option<i64>,
}

/// Overall edge status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EdgeStatus {
    /// Paired hub, if any.
    pub hub: Option<String>,
    /// Items, most recent first.
    pub items: Vec<ItemStatus>,
    /// Where finished items are written.
    pub library: PathBuf,
    /// Unix time a pause ends ([`PAUSED_INDEFINITELY`] if open-ended), if
    /// paused now.
    pub paused_until: Option<i64>,
    /// Latest link numbers from the seeper, if it has ever run.
    pub link: Option<LinkStats>,
    /// Current unix time, for judging freshness and ETAs consistently.
    pub now: i64,
}

impl EdgeStatus {
    /// Seconds until everything pending has arrived at the measured rate, if
    /// the seeper is running and receiving.
    #[must_use]
    pub fn eta_secs(&self) -> Option<u64> {
        let link = self.link.as_ref().filter(|l| l.is_fresh(self.now))?;
        let bytes_per_sec = link.estimate_bps() / 8;
        if bytes_per_sec == 0 {
            return None;
        }
        let remaining: u64 = self
            .items
            .iter()
            .filter(|i| i.state == "pending" || i.state == "seeping")
            .map(|i| i.size.saturating_sub(i.have))
            .sum();
        Some(remaining / bytes_per_sec)
    }
}

/// Reads edge status from the database. Safe while the seeper runs.
pub fn status(config: &Config) -> Result<EdgeStatus> {
    let dir = edge_dir(config)?;
    let db = open_db(&dir)?;
    let hub = get_state(&db, KEY_HUB_ADDR)?
        .map(|s| serde_json::from_str::<EndpointAddr>(&s))
        .transpose()?
        .map(|addr| addr.id.to_string());
    let mut stmt = db.prepare(
        "SELECT i.id, i.title, i.state, i.kind,
                coalesce(sum(b.size), 0), coalesce(sum(b.have_bytes), 0), i.started_at
         FROM items i LEFT JOIN item_blobs b ON b.item_id = i.id
         GROUP BY i.id ORDER BY i.id DESC",
    )?;
    let items = stmt
        .query_map([], |r| {
            Ok(ItemStatus {
                id: r.get(0)?,
                title: r.get(1)?,
                state: r.get(2)?,
                kind: r.get(3)?,
                size: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
                have: u64::try_from(r.get::<_, i64>(5)?).unwrap_or(0),
                started_at: r.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let now = governor::unix_now();
    let paused_until = paused_until(&db)?.filter(|until| *until > now);
    let link =
        get_state(&db, KEY_LINK_STATS)?.and_then(|s| serde_json::from_str::<LinkStats>(&s).ok());
    Ok(EdgeStatus {
        hub,
        items,
        library: dir.join("library"),
        paused_until,
        link,
        now,
    })
}

/// A finished item's files, as they sit in the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryItem {
    /// Edge-local item ID.
    pub id: i64,
    /// Title from the hub.
    pub title: String,
    /// `file`, `video`, `audio`, ...
    pub kind: String,
    /// Files in blob order.
    pub files: Vec<LibraryFile>,
    /// The item's folder.
    pub dir: PathBuf,
}

/// One file of a finished item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryFile {
    /// File name, already safe for the local file system.
    pub name: String,
    /// Bytes.
    pub size: u64,
    /// `file` for the content, `cover` for its image, ...
    pub role: String,
}

/// Looks up a finished item. `None` if it does not exist or is incomplete.
pub fn library_item(config: &Config, id: i64) -> Result<Option<LibraryItem>> {
    let dir = edge_dir(config)?;
    let db = open_db(&dir)?;
    let Some((title, kind)) = db
        .query_row(
            "SELECT title, kind FROM items WHERE id = ?1 AND state = 'complete'",
            params![id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut stmt =
        db.prepare("SELECT name, size, role FROM item_blobs WHERE item_id = ?1 ORDER BY position")?;
    let files = stmt
        .query_map(params![id], |r| {
            Ok(LibraryFile {
                name: safe_file_name(&r.get::<_, String>(0)?),
                size: u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                role: r.get(2)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(Some(LibraryItem {
        id,
        title,
        kind,
        files,
        dir: dir.join("library").join(id.to_string()),
    }))
}

fn paused_until(db: &Connection) -> Result<Option<i64>> {
    Ok(get_state(db, KEY_PAUSED_UNTIL)?.and_then(|s| s.parse().ok()))
}

/// An open edge: database, blob store, and endpoint.
pub(crate) struct Edge {
    db: Mutex<Connection>,
    store: FsStore,
    endpoint: Endpoint,
    config: Config,
    library: PathBuf,
    /// Shared with the page: the live control connection and a wake-up.
    link: HubLink,
    /// True while an item is transferring.
    busy: AtomicBool,
    /// Total payload bytes received this run, for throughput.
    received: AtomicU64,
}

impl Edge {
    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn paused_until(&self) -> Result<Option<i64>> {
        paused_until(&self.db())
    }

    async fn open(config: &Config, link: HubLink) -> Result<Self> {
        let dir = edge_dir(config)?;
        let db = open_db(&dir)?;
        let blobs = dir.join("blobs");
        let mut options = iroh_blobs::store::fs::options::Options::new(&blobs);
        options.gc = Some(gc_config(dir.clone()));
        let store = FsStore::load_with_opts(blobs.join("blobs.db"), options)
            .await
            .context("opening blob store (is another `seepd edge` already running?)")?;
        let endpoint = bind_endpoint(config, &dir).await?;
        let library = dir.join("library");
        std::fs::create_dir_all(&library)?;
        Ok(Self {
            db: Mutex::new(db),
            store,
            endpoint,
            config: config.clone(),
            library,
            link,
            busy: AtomicBool::new(false),
            received: AtomicU64::new(0),
        })
    }

    async fn close(self) -> Result<()> {
        self.endpoint.close().await;
        self.store.shutdown().await?;
        tracing::info!("edge stopped");
        Ok(())
    }
}
