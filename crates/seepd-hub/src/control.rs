//! Serves the control protocol to edges.

use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use seepd_link::EndpointId;
use seepd_link::proto::{self, MAX_FEED_WAIT_SECS, Request, Response};

use crate::jobs::Jobs;
use crate::state::Hub;

/// Most entries one `Browse` may ask for.
const MAX_BROWSE: u32 = 500;

/// iroh protocol handler for [`seepd_link::CONTROL_ALPN`].
#[derive(Debug, Clone)]
pub struct ControlProtocol(pub Arc<Jobs>);

impl ProtocolHandler for ControlProtocol {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let remote = conn.remote_id();
        // Each request gets its own stream; serve until the edge hangs up.
        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
            let jobs = self.0.clone();
            tokio::spawn(async move {
                let response = match proto::read_request(&mut recv).await {
                    Ok(request) => handle(&jobs, remote, request).await,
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

async fn handle(jobs: &Arc<Jobs>, remote: EndpointId, request: Request) -> Response {
    let hub: &Hub = &jobs.hub;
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
        Request::Catalog => Response::Catalog {
            catalog: jobs.catalog(),
        },
        Request::Browse {
            module,
            query,
            limit,
        } => {
            let Some((_, m)) = jobs.modules.get(&module) else {
                return Response::error(format!("the hub has no module `{module}`"));
            };
            let limit = usize::try_from(limit.clamp(1, MAX_BROWSE)).unwrap_or(30);
            match m.list(query.as_deref(), limit).await {
                Ok(entries) => Response::Entries { entries },
                Err(err) => Response::error(format!("{module}: {err:#}")),
            }
        }
        Request::Submit { request, spec } => {
            if spec.module == "file" {
                return Response::error("files on the hub can only be added on the hub");
            }
            match jobs.submit_once(remote, request, &spec) {
                Ok(task_ids) => Response::Submitted { task_ids },
                Err(err) => Response::error(format!("{err:#}")),
            }
        }
        Request::Watched { item_id, watched } => match jobs.set_watched(item_id, watched).await {
            Ok(()) => Response::Ok,
            Err(err) => {
                tracing::warn!(item_id, watched, "can't pass on watched status: {err:#}");
                Response::error(format!("{err:#}"))
            }
        },
        Request::Tasks { ids } => {
            let ids: Vec<i64> = ids.into_iter().take(1000).collect();
            match hub.tasks_by_id(&ids) {
                Ok(tasks) => Response::Tasks { tasks },
                Err(err) => {
                    tracing::error!("task query failed: {err:#}");
                    Response::error("internal error")
                }
            }
        }
    }
}
