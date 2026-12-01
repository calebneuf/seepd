//! One-time pairing tickets.
//!
//! A ticket carries the hub's address and a random secret. The edge presents
//! the secret over an authenticated iroh connection; the hub then remembers
//! the edge's endpoint ID and forgets the secret.

use std::fmt;
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "seepd1";

/// Everything an edge needs to pair with a hub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairTicket {
    /// How to reach the hub.
    pub hub: EndpointAddr,
    /// One-time secret.
    pub secret: String,
}

impl PairTicket {
    /// Creates a ticket for `hub` with a fresh random secret.
    pub fn generate(hub: EndpointAddr) -> Result<Self> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no system randomness: {e}"))?;
        Ok(Self {
            hub,
            secret: HEXLOWER.encode(&bytes),
        })
    }
}

impl fmt::Display for PairTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let json = serde_json::to_vec(self).map_err(|_| fmt::Error)?;
        write!(f, "{PREFIX}{}", BASE64URL_NOPAD.encode(&json))
    }
}

impl FromStr for PairTicket {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let Some(body) = s.trim().strip_prefix(PREFIX) else {
            bail!("not a seepd pairing ticket (expected it to start with {PREFIX:?})");
        };
        let json = BASE64URL_NOPAD
            .decode(body.as_bytes())
            .context("ticket is damaged (bad encoding)")?;
        serde_json::from_slice(&json).context("ticket is damaged (bad contents)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let id = iroh::SecretKey::generate().public();
        let ticket = PairTicket::generate(EndpointAddr::from(id)).unwrap();
        assert_eq!(ticket.secret.len(), 32);
        let text = ticket.to_string();
        assert!(text.starts_with(PREFIX));
        assert_eq!(text.parse::<PairTicket>().unwrap(), ticket);
    }

    #[test]
    fn rejects_foreign_and_damaged() {
        assert!("hello".parse::<PairTicket>().is_err());
        assert!("seepd1!!!!".parse::<PairTicket>().is_err());
    }
}
