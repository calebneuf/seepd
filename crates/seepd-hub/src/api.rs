//! The hub's local management API (JSON over HTTP).
//!
//! Used by `seepd hub add|browse|modules|tasks|pair|status` today and by the
//! web UI later. It has no authentication yet, so it binds to loopback by
//! default.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use seepd_core::TaskSpec;
use seepd_core::api::{ApiError, Entry, HubStatus, ModuleInfo, PairCode, TaskCreated, TaskInfo};
use serde::Deserialize;

use crate::jobs::Jobs;
use crate::state::PAIR_TICKET_TTL;

/// Builds the API router.
pub fn router(jobs: Arc<Jobs>) -> Router {
    Router::new()
        .route("/api/status", get(status))
        .route("/api/tasks", post(create_task).get(list_tasks))
        .route("/api/modules", get(list_modules))
        .route("/api/modules/{name}/items", get(browse))
        .route("/api/pair", post(pair))
        .with_state(jobs)
}

#[derive(Deserialize)]
struct BrowseQuery {
    q: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct TasksQuery {
    limit: Option<u32>,
}

async fn list_modules(State(jobs): State<Arc<Jobs>>) -> Json<Vec<ModuleInfo>> {
    Json(jobs.modules.infos())
}

async fn browse(
    State(jobs): State<Arc<Jobs>>,
    Path(name): Path<String>,
    Query(query): Query<BrowseQuery>,
) -> Result<Json<Vec<Entry>>, Error> {
    let Some((_, module)) = jobs.modules.get(&name) else {
        return Err(Error(
            StatusCode::NOT_FOUND,
            format!("unknown module `{name}` (see `seepd hub modules`)"),
        ));
    };
    let limit = query.limit.unwrap_or(30).clamp(1, 500);
    module
        .list(query.q.as_deref(), limit)
        .await
        .map(Json)
        .map_err(|e| Error(StatusCode::BAD_GATEWAY, format!("{name}: {e:#}")))
}

async fn list_tasks(
    State(jobs): State<Arc<Jobs>>,
    Query(query): Query<TasksQuery>,
) -> Result<Json<Vec<TaskInfo>>, Error> {
    let limit = query.limit.unwrap_or(30).clamp(1, 1000);
    Ok(Json(jobs.hub.tasks(limit).map_err(Error::internal)?))
}

async fn status(State(jobs): State<Arc<Jobs>>) -> Result<Json<HubStatus>, Error> {
    let hub = &jobs.hub;
    let (peers, items) = hub.counts().map_err(Error::internal)?;
    Ok(Json(HubStatus {
        node_id: hub.node_id().to_string(),
        peers,
        items,
    }))
}

async fn create_task(
    State(jobs): State<Arc<Jobs>>,
    Json(spec): Json<TaskSpec>,
) -> Result<Json<TaskCreated>, Error> {
    match spec.module.as_str() {
        "file" => {
            let [path] = spec.args.as_slice() else {
                return Err(Error::bad_request("module `file` takes exactly one path"));
            };
            let (task_id, item_id) = jobs
                .hub
                .ingest_file(&PathBuf::from(path))
                .await
                .map_err(|e| Error::bad_request(format!("{e:#}")))?;
            Ok(Json(TaskCreated {
                task_id,
                item_id: Some(item_id),
                task_ids: vec![task_id],
            }))
        }
        _ => {
            let task_ids = jobs
                .submit(&spec)
                .map_err(|e| Error::bad_request(format!("{e:#}")))?;
            Ok(Json(TaskCreated {
                task_id: task_ids[0],
                item_id: None,
                task_ids,
            }))
        }
    }
}

async fn pair(State(jobs): State<Arc<Jobs>>) -> Result<Json<PairCode>, Error> {
    let ticket = jobs.hub.create_pair_ticket().map_err(Error::internal)?;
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
