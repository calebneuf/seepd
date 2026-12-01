//! The link between hub and edge.
//!
//! Everything that touches iroh lives behind this crate's API, so the rest of
//! seepd is insulated from iroh's fast-moving interfaces:
//!
//! - [`identity`]: each node's persistent key.
//! - [`endpoint`]: binding an iroh endpoint from config.
//! - [`proto`]: the small JSON control protocol on [`CONTROL_ALPN`].
//! - [`ticket`]: one-time pairing tickets.
//! - [`rate`]: the token bucket behind the hard rate cap.
//! - [`adaptive`]: the delay-based controller that yields to other traffic.
//!
//! Bulk data moves with `iroh-blobs` on [`BLOBS_ALPN`]: BLAKE3-verified,
//! resumable transfers.

pub mod adaptive;
pub mod endpoint;
pub mod identity;
pub mod proto;
pub mod rate;
pub mod ticket;

pub use adaptive::DelayController;
pub use endpoint::{BLOBS_ALPN, CONTROL_ALPN, bind};
pub use iroh::{Endpoint, EndpointAddr, EndpointId};
pub use rate::TokenBucket;
pub use ticket::PairTicket;
