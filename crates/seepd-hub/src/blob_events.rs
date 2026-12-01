//! Access control and pacing for blob transfers.
//!
//! iroh-blobs reports provider events through a channel. We intercept two:
//!
//! - **Connect**: only paired edges may download anything.
//! - **Throttle**: before each ~16 KiB chunk group is sent, wait for the
//!   edge's token bucket. Pacing at the sender keeps the satellite link's
//!   queue short, which is what keeps interactive traffic responsive.

use std::sync::Arc;
use std::time::Duration;

use iroh_blobs::provider::events::{
    AbortReason, ConnectMode, EventMask, EventSender, ProviderMessage, RequestMode, ThrottleMode,
};

use crate::state::Hub;

/// How often a paused (zero-rate) transfer re-checks its budget.
const PAUSE_POLL: Duration = Duration::from_secs(5);

/// Builds the event sender to hand to `BlobsProtocol::new`.
pub fn blob_events(hub: Arc<Hub>) -> EventSender {
    let mask = EventMask {
        connected: ConnectMode::Intercept,
        throttle: ThrottleMode::Intercept,
        // Edges only read; nobody may write into the hub's store.
        push: RequestMode::Disabled,
        ..EventMask::DEFAULT
    };
    let (sender, mut events) = EventSender::channel(64, mask);
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            match event {
                ProviderMessage::ClientConnected(msg) => {
                    let verdict = match msg.inner.endpoint_id {
                        Some(id) if hub.is_peer(&id) => {
                            hub.blob_conn_opened(msg.inner.connection_id, id);
                            Ok(())
                        }
                        other => {
                            tracing::warn!(endpoint = ?other.map(|id| id.fmt_short().to_string()), "rejected blob connection from unpaired endpoint");
                            Err(AbortReason::Permission)
                        }
                    };
                    msg.tx.send(verdict).await.ok();
                }
                ProviderMessage::ConnectionClosed(msg) => {
                    hub.blob_conn_closed(msg.inner.connection_id);
                }
                ProviderMessage::Throttle(msg) => {
                    let hub = hub.clone();
                    tokio::spawn(async move {
                        pace(&hub, msg.inner.connection_id, msg.inner.size).await;
                        msg.tx.send(Ok(())).await.ok();
                    });
                }
                _ => {}
            }
        }
    });
    sender
}

async fn pace(hub: &Hub, conn_id: u64, bytes: u64) {
    loop {
        let wait = hub.reserve(conn_id, bytes);
        if wait == Duration::MAX {
            tokio::time::sleep(PAUSE_POLL).await;
            continue;
        }
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        return;
    }
}
