//! The seepd web pages.
//!
//! Today: the edge page, served on the van's LAN by `seepd edge`, with an
//! optional password ([`auth`]). It reads
//! and changes state only through `seepd-edge`'s public functions (which go
//! through the database), so it can never get in the seeper's way.
//!
//! Everything (styles, script, templates) is compiled into the binary: the
//! page must load with no internet at all.

pub mod auth;
mod edge;
mod view;

use std::future::Future;
use std::net::SocketAddr;

use anyhow::{Context, Result};
use seepd_core::Config;

pub use edge::router as edge_router;

/// Serves the edge page until `shutdown` completes.
pub async fn serve_edge(
    config: Config,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let listen = config.edge.ui.listen;
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding the edge page on {listen}"))?;
    let addr: SocketAddr = listener.local_addr()?;
    tracing::info!(url = %page_url(addr), "edge page ready");
    axum::serve(listener, edge::router(config))
        .with_graceful_shutdown(shutdown)
        .await
        .context("serving the edge page")
}

fn page_url(addr: SocketAddr) -> String {
    if addr.ip().is_unspecified() {
        format!("http://<this machine>:{}", addr.port())
    } else {
        format!("http://{addr}")
    }
}
