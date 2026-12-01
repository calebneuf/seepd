//! Serves the control protocol to edges.

use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use seepd_link::EndpointId;
use seepd_link::proto::{self, MAX_FEED_WAIT_SECS, Request, Response};

use crate::state::Hub;

/// iroh protocol handler for [`seepd_link::CONTROL_ALPN`].
#[derive(Debug, Clone)]
pub struct ControlProtocol(pub Arc<Hub>);

impl ProtocolHandler for ControlProtocol {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let remote = conn.remote_id();
        // Each request gets its own stream; serve until the edge hangs up.
        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
            let hub = self.0.clone();
            tokio::spawn(async move {
                let response = match proto::read_request(&mut recv).await {
                    Ok(request) => handle(&hub, remote, request).await,
                    Err(err) => Response::error(format!("bad request: {err:#}")),
                };
                if let Err(err) = proto::write_response(&mut send, &response).await {
                    tracing::debug!(edge = %remote.fmt_short(), "control reply failed: {err:#}");
                }
            });
        }
        Ok(())
    }
}

async fn handle(hub: &Hub, remote: EndpointId, request: Request) -> Response {
    if let Request::Pair { secret, name } = &request {
        return match hub.pair(remote, secret, name) {
            Ok(()) => Response::Ok,
            Err(err) => Response::error(format!("{err:#}")),
        };
    }
    if !hub.is_peer(&remote) {
        return Response::error("not paired with this hub");
    }
    match request {
        Request::Pair { .. } => unreachable!("handled above"),
        Request::Ping => Response::Ok,
        Request::SetRate { rate } => {
            hub.set_rate(remote, rate);
            Response::Ok
        }
        Request::Feed {
            after,
            limit,
            wait_secs,
        } => {
            let wait = Duration::from_secs(wait_secs.min(MAX_FEED_WAIT_SECS).into());
            match hub.feed(after, limit.clamp(1, 1000), wait).await {
                Ok(manifests) => Response::Feed { manifests },
                Err(err) => {
                    tracing::error!("feed query failed: {err:#}");
                    Response::error("internal error")
                }
            }
        }
    }
}
