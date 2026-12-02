//! The seeper: follow the hub's feed and pull blobs, one item at a time.
//!
//! Reliability comes from three properties:
//!
//! - **Verified, resumable transfer.** iroh-blobs checks every range against
//!   its BLAKE3 hash and `fetch` only asks for ranges not yet on disk, so an
//!   outage or restart costs at most the chunk in flight.
//! - **Durable cursor.** Feed entries are recorded before any bytes move, so
//!   nothing announced is ever forgotten.
//! - **Retry with backoff.** Any error ends the session; the loop reconnects
//!   with exponential backoff.
//!
//! Rate decisions live in [`crate::governor`], which runs beside the feed loop
//! in every session; the hub enforces whatever rate it was last told.

use std::convert::Infallible;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_lite::StreamExt;
use iroh::endpoint::Connection;
use iroh_blobs::Hash;
use iroh_blobs::api::remote::GetProgressItem;
use seepd_core::{LinkMode, Manifest};
use seepd_db::rusqlite::{OptionalExtension, params};
use seepd_link::proto::{self, MAX_FEED_WAIT_SECS, Request, Response};
use seepd_link::{BLOBS_ALPN, CONTROL_ALPN, EndpointAddr};

use crate::governor::Governor;
use crate::{
    Edge, KEY_FEED_CURSOR, KEY_HUB_ADDR, KEY_LINK_STATS, LinkStats, get_state, safe_file_name,
    set_state,
};

const FEED_BATCH: u32 = 100;
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(5 * 60);
const UNPAIRED_RECHECK: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_secs(2);
const OFFLINE_HEARTBEAT: Duration = Duration::from_secs(5);
/// How often watched items are checked against the delete policy.
const SWEEP_EVERY: Duration = Duration::from_secs(60);
/// How often queued requests are checked for when nobody wakes the seeper.
const DELIVER_EVERY: Duration = Duration::from_secs(5);
/// How often the hub is asked how requested tasks are doing.
const TASK_POLL_EVERY: Duration = Duration::from_secs(10);

/// Clears the page's view of the connection when a session ends.
struct LinkGuard<'a>(&'a crate::HubLink);

impl Drop for LinkGuard<'_> {
    fn drop(&mut self) {
        self.0.set(None);
    }
}

struct PendingItem {
    id: i64,
    title: String,
    blobs: Vec<PendingBlob>,
}

struct PendingBlob {
    position: i64,
    name: String,
    hash: Hash,
    size: u64,
}

/// Clears the busy flag when an item transfer ends, however it ends.
struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Edge {
    /// Seeps until `shutdown` completes, reconnecting after failures.
    pub(crate) async fn seep_until(&self, shutdown: impl Future<Output = ()>) {
        // Storage clean-up runs whether or not the hub is reachable.
        tokio::select! {
            () = self.seep_loop(shutdown) => {}
            never = self.sweep_storage() => match never {},
        }
    }

    /// Applies the delete-after-watching policy every [`SWEEP_EVERY`].
    async fn sweep_storage(&self) -> Infallible {
        loop {
            let config = self.config.clone();
            match tokio::task::spawn_blocking(move || crate::storage::sweep(&config)).await {
                Ok(Ok(0)) => {}
                Ok(Ok(n)) => tracing::info!(deleted = n, "deleted watched items"),
                Ok(Err(e)) => tracing::warn!("storage sweep failed: {e:#}"),
                Err(e) => tracing::warn!("storage sweep panicked: {e}"),
            }
            tokio::time::sleep(SWEEP_EVERY).await;
        }
    }

    async fn seep_loop(&self, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        let mut backoff = RETRY_MIN;
        let mut warned_unpaired = false;
        let mut governor = Governor::new(&self.config.edge);
        loop {
            let hub = match self.hub_addr() {
                Ok(Some(hub)) => hub,
                Ok(None) => {
                    if !warned_unpaired {
                        tracing::warn!("not paired yet: run `seepd edge pair <ticket>`");
                        warned_unpaired = true;
                    }
                    tokio::select! {
                        () = &mut shutdown => return,
                        () = tokio::time::sleep(UNPAIRED_RECHECK) => continue,
                    }
                }
                Err(err) => {
                    tracing::error!("cannot read hub address: {err:#}");
                    return;
                }
            };

            let Err(err) = tokio::select! {
                () = &mut shutdown => return,
                result = self.session(hub, &mut backoff, &mut governor) => result,
            };
            tracing::warn!(retry_in = ?backoff, "link session ended: {err:#}");
            if self.config.link.mode == LinkMode::Direct {
                tracing::info!(
                    "direct mode reaches the hub only at the address it had when pairing; \n                     give the hub a fixed [link] bind port, or use mode = \"n0\""
                );
            }
            // Keep status fresh while waiting, so the page says "can't reach
            // the hub" rather than "not running".
            let retry_at = Instant::now() + backoff;
            loop {
                self.publish_offline(&err);
                let left = retry_at.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                tokio::select! {
                    () = &mut shutdown => return,
                    () = tokio::time::sleep(left.min(OFFLINE_HEARTBEAT)) => {}
                }
            }
            backoff = (backoff * 2).min(RETRY_MAX);
        }
    }

    /// One connected session. Only returns on error.
    async fn session(
        &self,
        hub: EndpointAddr,
        backoff: &mut Duration,
        governor: &mut Governor,
    ) -> Result<Infallible> {
        let control = self
            .endpoint
            .connect(hub.clone(), CONTROL_ALPN)
            .await
            .context("connecting to hub")?;
        // Tell the hub the current rate before any data moves.
        governor.reset_session();
        governor.tick(self, &control).await?;
        let blobs = self
            .endpoint
            .connect(hub, BLOBS_ALPN)
            .await
            .context("opening blob connection")?;
        tracing::info!("connected to hub");
        *backoff = RETRY_MIN;
        self.link.set(Some(control.clone()));
        let _link = LinkGuard(&self.link);

        tokio::select! {
            result = self.govern(governor, &control) => result,
            result = self.follow_feed(&control, &blobs) => result,
            result = self.deliver_requests(&control) => result,
        }
    }

    /// Delivers requests picked on the page and tracks their tasks, forever.
    async fn deliver_requests(&self, control: &Connection) -> Result<Infallible> {
        let mut last_poll: Option<Instant> = None;
        loop {
            let poll = last_poll.is_none_or(|t| t.elapsed() >= TASK_POLL_EVERY);
            crate::requests::deliver(self, control, poll).await?;
            if poll {
                last_poll = Some(Instant::now());
            }
            tokio::select! {
                () = self.link.woken() => {}
                () = tokio::time::sleep(DELIVER_EVERY) => {}
            }
        }
    }

    /// Re-evaluates the rate every probe interval.
    async fn govern(&self, governor: &mut Governor, control: &Connection) -> Result<Infallible> {
        let every = self
            .config
            .edge
            .adaptive
            .probe_every
            .0
            .max(Duration::from_millis(200));
        loop {
            tokio::time::sleep(every).await;
            governor.tick(self, control).await?;
        }
    }

    /// Records new feed entries and transfers pending items, forever.
    async fn follow_feed(&self, control: &Connection, blobs: &Connection) -> Result<Infallible> {
        loop {
            let idle = self.next_pending()?.is_none();
            let wait_secs = if idle { MAX_FEED_WAIT_SECS } else { 0 };
            let after = self.cursor()?;
            let response = proto::call(
                control,
                &Request::Feed {
                    after,
                    limit: FEED_BATCH,
                    wait_secs,
                },
            )
            .await?;
            let Response::Feed { manifests } = response else {
                bail!("unexpected reply to feed request");
            };
            self.record(&manifests)?;

            if let Some(item) = self.next_pending()? {
                self.seep_item(blobs, item).await?;
            }
        }
    }

    /// Records that the hub can't be reached right now.
    fn publish_offline(&self, err: &anyhow::Error) {
        let stats = LinkStats {
            state: "offline".to_owned(),
            rate_bps: 0,
            ceiling_bps: 0,
            throughput_bps: 0,
            rtt_ms: None,
            base_rtt_ms: None,
            updated_at: crate::governor::unix_now(),
            error: Some(format!("{err:#}")),
            history_kbps: Vec::new(),
            sample_secs: 0,
            average_bps: 0,
        };
        let saved = serde_json::to_string(&stats)
            .map_err(anyhow::Error::from)
            .and_then(|json| set_state(&self.db(), KEY_LINK_STATS, &json));
        if let Err(e) = saved {
            tracing::warn!("cannot record link status: {e:#}");
        }
    }

    fn hub_addr(&self) -> Result<Option<EndpointAddr>> {
        get_state(&self.db(), KEY_HUB_ADDR)?
            .map(|s| serde_json::from_str(&s).context("stored hub address is corrupt"))
            .transpose()
    }

    fn cursor(&self) -> Result<i64> {
        Ok(get_state(&self.db(), KEY_FEED_CURSOR)?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0))
    }

    /// Stores newly announced items and advances the cursor, atomically.
    fn record(&self, manifests: &[Manifest]) -> Result<()> {
        let Some(last) = manifests.last() else {
            return Ok(());
        };
        let mut db = self.db();
        let tx = db.transaction()?;
        for m in manifests {
            tx.execute(
                "INSERT INTO items (hub_item_id, title, kind, metadata, hub_task_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (hub_item_id) DO NOTHING",
                params![
                    m.item_id,
                    m.title,
                    m.kind,
                    serde_json::to_string(&m.meta)?,
                    m.task_id
                ],
            )?;
            let item_id: i64 = tx.query_row(
                "SELECT id FROM items WHERE hub_item_id = ?1",
                params![m.item_id],
                |r| r.get(0),
            )?;
            for (position, blob) in m.blobs.iter().enumerate() {
                tx.execute(
                    "INSERT INTO item_blobs (item_id, position, role, name, hash, size)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (item_id, position) DO NOTHING",
                    params![
                        item_id,
                        i64::try_from(position)?,
                        blob.role,
                        blob.name,
                        blob.hash,
                        i64::try_from(blob.size)?
                    ],
                )?;
            }
            tracing::info!(title = %m.title, size = m.total_size(), "queued");
        }
        set_state(&tx, KEY_FEED_CURSOR, &last.cursor.to_string())?;
        tx.commit()?;
        Ok(())
    }

    /// The next item to work on: unfinished ones first, then by priority.
    fn next_pending(&self) -> Result<Option<PendingItem>> {
        let db = self.db();
        let item: Option<(i64, String)> = db
            .query_row(
                "SELECT id, title FROM items WHERE state IN ('pending', 'seeping')
                 ORDER BY state = 'seeping' DESC, priority DESC, created_at, id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((id, title)) = item else {
            return Ok(None);
        };
        let mut stmt = db.prepare_cached(
            "SELECT position, name, hash, size FROM item_blobs WHERE item_id = ?1 ORDER BY position",
        )?;
        let blobs = stmt
            .query_map(params![id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?
            .map(|row| {
                let (position, name, hash, size) = row?;
                Ok(PendingBlob {
                    position,
                    name,
                    hash: hash.parse().with_context(|| format!("bad hash {hash:?}"))?,
                    size: u64::try_from(size)?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(PendingItem { id, title, blobs }))
    }

    fn set_item_state(&self, item_id: i64, state: &str) -> Result<()> {
        // Never revive an item deleted from the page meanwhile.
        self.db().execute(
            "UPDATE items SET state = ?2,
               started_at = CASE WHEN ?2 = 'seeping' THEN coalesce(started_at, unixepoch())
                            ELSE started_at END,
               completed_at = CASE WHEN ?2 = 'complete' THEN unixepoch() ELSE completed_at END
             WHERE id = ?1 AND state != 'evicted'",
            params![item_id, state],
        )?;
        Ok(())
    }

    fn set_have(&self, item_id: i64, position: i64, have: u64, size: u64) -> Result<()> {
        self.db().execute(
            "UPDATE item_blobs SET have_bytes = ?3 WHERE item_id = ?1 AND position = ?2",
            params![item_id, position, i64::try_from(have.min(size))?],
        )?;
        Ok(())
    }

    async fn seep_item(&self, conn: &Connection, item: PendingItem) -> Result<()> {
        self.set_item_state(item.id, "seeping")?;
        tracing::info!(title = %item.title, "seeping");
        self.busy.store(true, Ordering::Relaxed);
        let _busy = BusyGuard(&self.busy);

        for blob in &item.blobs {
            let local = self.store.remote().local(blob.hash).await?;
            if !local.is_complete() {
                let base = local.local_bytes();
                self.set_have(item.id, blob.position, base, blob.size)?;
                let mut progress = self.store.remote().fetch(conn.clone(), blob.hash).stream();
                let mut last_write = Instant::now();
                let mut counted = 0;
                while let Some(event) = progress.next().await {
                    match event {
                        GetProgressItem::Progress(got) => {
                            self.received
                                .fetch_add(got.saturating_sub(counted), Ordering::Relaxed);
                            counted = got;
                            if last_write.elapsed() >= PROGRESS_EVERY {
                                self.set_have(item.id, blob.position, base + got, blob.size)?;
                                last_write = Instant::now();
                            }
                        }
                        GetProgressItem::Done(_) => break,
                        GetProgressItem::Error(err) => {
                            return Err(err).context("blob transfer failed");
                        }
                    }
                }
            }
            self.set_have(item.id, blob.position, blob.size, blob.size)?;
        }

        let dir = self.library.join(item.id.to_string());
        tokio::fs::create_dir_all(&dir).await?;
        for blob in &item.blobs {
            let target: PathBuf = dir.join(safe_file_name(&blob.name));
            if tokio::fs::try_exists(&target).await? {
                tokio::fs::remove_file(&target).await?;
            }
            self.store
                .blobs()
                .export(blob.hash, &target)
                .await
                .with_context(|| format!("writing {}", target.display()))?;
            sync_file(&target)
                .await
                .with_context(|| format!("flushing {}", target.display()))?;
        }
        sync_dir(&dir)
            .await
            .with_context(|| format!("flushing {}", dir.display()))?;
        // Only now are the bytes and their names on disk, so a power cut after
        // this line cannot leave a "complete" item with a short or missing file.
        self.set_item_state(item.id, "complete")?;
        tracing::info!(title = %item.title, path = %dir.display(), "complete");
        Ok(())
    }
}

/// Forces a file's contents to stable storage. Opened for writing (without
/// truncating) because Windows refuses to flush a read-only handle.
async fn sync_file(path: &std::path::Path) -> std::io::Result<()> {
    tokio::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .await?
        .sync_all()
        .await
}

/// Forces a directory's entries (new file names) to stable storage. Windows
/// cannot open directories this way and journals names itself, so it skips.
async fn sync_dir(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        tokio::fs::File::open(path).await?.sync_all().await?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
