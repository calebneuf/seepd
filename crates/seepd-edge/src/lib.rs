//! The edge role: seeps content from the hub over a slow link and keeps it
//! in a local library.
//!
//! Lifecycle: [`pair`] once with a ticket from the hub, then [`run`] the
//! seeper. [`status`] reads progress from the database and is safe to call
//! while the seeper runs.

mod names;
mod seeper;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use iroh_blobs::store::fs::FsStore;
use seepd_core::Config;
use seepd_db::Connection;
use seepd_db::rusqlite::{OptionalExtension, params};
use seepd_link::proto::{self, Request};
use seepd_link::{CONTROL_ALPN, Endpoint, EndpointAddr, PairTicket};

pub use names::safe_file_name;

/// Database migrations, oldest first. Append only.
const MIGRATIONS: &[&str] = &[include_str!("../migrations/0001_init.sql")];

/// The edge's directory inside the data dir.
pub const DIR: &str = "edge";

const KEY_HUB_ADDR: &str = "hub_addr";
const KEY_FEED_CURSOR: &str = "feed_cursor";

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
    let edge = Edge::open(config).await?;
    tracing::info!(
        node_id = %edge.endpoint.id(),
        max_rate = %config.edge.max_rate,
        library = %edge.library.display(),
        "edge ready"
    );
    edge.seep_until(shutdown).await;
    edge.close().await
}

/// One item's progress, as stored on the edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemStatus {
    /// Edge-local item ID.
    pub id: i64,
    /// Title from the hub.
    pub title: String,
    /// `pending`, `seeping`, `complete`, or `evicted`.
    pub state: String,
    /// Total bytes.
    pub size: u64,
    /// Verified bytes on disk.
    pub have: u64,
}

/// Overall edge status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeStatus {
    /// Paired hub, if any.
    pub hub: Option<String>,
    /// Items, most recent first.
    pub items: Vec<ItemStatus>,
    /// Where finished items are written.
    pub library: PathBuf,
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
        "SELECT i.id, i.title, i.state,
                coalesce(sum(b.size), 0), coalesce(sum(b.have_bytes), 0)
         FROM items i LEFT JOIN item_blobs b ON b.item_id = i.id
         GROUP BY i.id ORDER BY i.id DESC",
    )?;
    let items = stmt
        .query_map([], |r| {
            Ok(ItemStatus {
                id: r.get(0)?,
                title: r.get(1)?,
                state: r.get(2)?,
                size: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                have: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(EdgeStatus {
        hub,
        items,
        library: dir.join("library"),
    })
}

/// An open edge: database, blob store, and endpoint.
pub(crate) struct Edge {
    db: Mutex<Connection>,
    store: FsStore,
    endpoint: Endpoint,
    config: Config,
    library: PathBuf,
}

impl Edge {
    async fn open(config: &Config) -> Result<Self> {
        let dir = edge_dir(config)?;
        let db = open_db(&dir)?;
        let store = FsStore::load(dir.join("blobs"))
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
        })
    }

    async fn close(self) -> Result<()> {
        self.endpoint.close().await;
        self.store.shutdown().await?;
        tracing::info!("edge stopped");
        Ok(())
    }
}
