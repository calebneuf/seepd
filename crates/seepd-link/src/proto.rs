//! The control protocol.
//!
//! One request and one response per bidirectional QUIC stream, each a JSON
//! document terminated by the end of the stream. Simple to debug, and the
//! messages are tiny next to the media they describe.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use seepd_core::{Manifest, Rate};
use serde::{Deserialize, Serialize};

/// Largest message either side will read.
const MAX_MESSAGE: usize = 4 * 1024 * 1024;

/// Longest the hub will hold a feed request open.
pub const MAX_FEED_WAIT_SECS: u32 = 25;

/// Edge → hub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Redeem a pairing secret. The only request allowed before pairing.
    Pair {
        /// Secret from the pairing ticket.
        secret: String,
        /// Friendly name for this edge, shown on the hub.
        name: String,
    },
    /// Round-trip probe for the adaptive rate controller. Answered with `Ok`.
    Ping,
    /// Set the rate the hub may send blobs to this edge at.
    SetRate {
        /// Hard cap.
        rate: Rate,
    },
    /// Fetch feed entries after `after`, waiting up to `wait_secs` for new
    /// ones if there are none yet.
    Feed {
        /// Last cursor the edge has seen; 0 for the beginning.
        after: i64,
        /// Maximum entries to return.
        limit: u32,
        /// Long-poll time, capped at [`MAX_FEED_WAIT_SECS`].
        wait_secs: u32,
    },
}

/// Hub → edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// The request succeeded and has no payload.
    Ok,
    /// Feed entries, oldest first. Empty if none arrived in time.
    Feed {
        /// The entries.
        manifests: Vec<Manifest>,
    },
    /// The request failed.
    Error {
        /// What went wrong.
        message: String,
    },
}

impl Response {
    /// Builds an error response.
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
        }
    }

    /// Turns `Error` into `Err`.
    pub fn into_result(self) -> Result<Self> {
        match self {
            Self::Error { message } => bail!("hub refused request: {message}"),
            other => Ok(other),
        }
    }
}

/// How long the hub gets to answer, on top of any long-poll wait. A dead
/// link otherwise goes unnoticed until QUIC's idle timeout.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Sends one request on a new stream and waits for its response, giving up
/// after [`REPLY_TIMEOUT`] (plus the long-poll wait for feed requests).
pub async fn call(conn: &Connection, request: &Request) -> Result<Response> {
    let wait = match request {
        Request::Feed { wait_secs, .. } => {
            Duration::from_secs(u64::from((*wait_secs).min(MAX_FEED_WAIT_SECS)))
        }
        _ => Duration::ZERO,
    };
    let limit = REPLY_TIMEOUT + wait;
    tokio::time::timeout(limit, exchange(conn, request))
        .await
        .map_err(|_| anyhow::anyhow!("hub did not answer within {} s", limit.as_secs()))?
}

async fn exchange(conn: &Connection, request: &Request) -> Result<Response> {
    let (mut send, mut recv) = conn.open_bi().await.context("opening control stream")?;
    write_json(&mut send, request).await?;
    let response: Response = read_json(&mut recv).await?;
    response.into_result()
}

/// Reads a request (hub side).
pub async fn read_request(recv: &mut RecvStream) -> Result<Request> {
    read_json(recv).await
}

/// Writes a response (hub side).
pub async fn write_response(send: &mut SendStream, response: &Response) -> Result<()> {
    write_json(send, response).await
}

async fn write_json<T: Serialize>(send: &mut SendStream, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    send.write_all(&bytes).await.context("sending message")?;
    send.finish().context("finishing stream")?;
    Ok(())
}

async fn read_json<T: for<'de> Deserialize<'de>>(recv: &mut RecvStream) -> Result<T> {
    let bytes = recv
        .read_to_end(MAX_MESSAGE)
        .await
        .context("reading message")?;
    serde_json::from_slice(&bytes).context("decoding message")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format_is_tagged_json() {
        let req = Request::SetRate {
            rate: Rate(350_000),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(json, r#"{"type":"set_rate","rate":"350kbps"}"#);
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), req);
    }

    #[test]
    fn error_response_becomes_err() {
        assert!(Response::error("nope").into_result().is_err());
        assert!(Response::Ok.into_result().is_ok());
    }
}
