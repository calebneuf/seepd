//! Binding an iroh endpoint from seepd config.

use anyhow::{Context, Result};
use iroh::endpoint::presets;
use iroh::{Endpoint, RelayMode, SecretKey};
use seepd_core::LinkMode;
use seepd_core::config::LinkConfig;

/// ALPN for the seepd control protocol (tasks, feed, pairing).
pub const CONTROL_ALPN: &[u8] = b"seepd/control/1";

/// ALPN for bulk blob transfer.
pub const BLOBS_ALPN: &[u8] = iroh_blobs::ALPN;

/// Binds an endpoint with the given identity.
///
/// Protocols are registered later by an iroh `Router` (hub) or not at all
/// (edge, which only dials out).
pub async fn bind(config: &LinkConfig, key: SecretKey) -> Result<Endpoint> {
    let mut builder = match config.mode {
        LinkMode::N0 => Endpoint::builder(presets::N0),
        LinkMode::Direct => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
    }
    .secret_key(key);

    if let Some(addr) = config.bind {
        builder = builder
            .clear_ip_transports()
            .bind_addr(addr)
            .with_context(|| format!("invalid link bind address {addr}"))?;
    }

    builder.bind().await.context("binding iroh endpoint")
}
