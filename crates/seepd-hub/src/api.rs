//! The hub's local management API (JSON over HTTP).
//!
//! Used by `seepd hub add|pair|status` today and by the web UI later. It has
//! no authentication yet, so it binds to loopback by default.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use seepd_core::TaskSpec;
use seepd_core::api::{ApiError, HubStatus, PairCode, TaskCreated};

use crate::state::{Hub, PAIR_TICKET_TTL};

/// Builds the API router.
pub fn router(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/api/status", get(status))
        .route("/api/tasks", post(create_task))
        .route("/api/pair", post(pair))
        .with_state(hub)
}

async fn status(State(hub): State<Arc<Hub>>) -> Result<Json<HubStatus>, Error> {
    let (peers, items) = hub.counts().map_err(Error::internal)?;
    Ok(Json(HubStatus {
        node_id: hub.node_id().to_string(),
        peers,
        items,
    }))
}

async fn create_task(
    State(hub): State<Arc<Hub>>,
    Json(spec): Json<TaskSpec>,
) -> Result<Json<TaskCreated>, Error> {
    match spec.module.as_str() {
        "file" => {
            let [path] = spec.args.as_slice() else {
                return Err(Error::bad_request("module `file` takes exactly one path"));
            };
            let (task_id, item_id) = hub
                .ingest_file(&PathBuf::from(path))
                .await
                .map_err(|e| Error::bad_request(format!("{e:#}")))?;
            Ok(Json(TaskCreated {
                task_id,
                item_id: Some(item_id),
            }))
        }
        other => Err(Error::bad_request(format!("unknown module `{other}`"))),
    }
}

async fn pair(State(hub): State<Arc<Hub>>) -> Result<Json<PairCode>, Error> {
    let ticket = hub.create_pair_ticket().map_err(Error::internal)?;
    Ok(Json(PairCode {
        ticket: ticket.to_string(),
        expires_in_secs: PAIR_TICKET_TTL.as_secs(),
    }))
}

/// An API error with an HTTP status.
struct Error(StatusCode, String);

impl Error {
    fn bad_request(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }

    fn internal(err: anyhow::Error) -> Self {
        tracing::error!("api error: {err:#}");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(ApiError { error: self.1 })).into_response()
    }
}
