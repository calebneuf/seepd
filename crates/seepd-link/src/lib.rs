//! The link between hub and edge.
//!
//! Today this crate holds the rate controller. The iroh transport, pairing,
//! and control RPC land here in milestone M1, behind this crate's API so the
//! rest of seepd never depends on iroh directly.

pub mod rate;

pub use rate::TokenBucket;
