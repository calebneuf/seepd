//! Routes for the edge page.

use std::sync::Arc;
use std::time::Duration;

use askama::Template;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use seepd_core::{ByteSize, Config};
use seepd_link::PairTicket;
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::view::{self, Live, Media, media_of};

type AppState = Arc<Config>;

const STYLE: &str = include_str!("../assets/style.css");
const SCRIPT: &str = include_str!("../assets/app.js");

/// Builds the edge page router.
pub fn router(config: Config) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/live", get(live_fragment))
        .route("/items/{id}", get(item_page))
        .route("/files/{id}/{name}", get(file))
        .route("/pause", post(pause))
        .route("/resume", post(resume))
        .route("/pair", post(pair))
        .route("/api/status", get(api_status))
        .route("/static/style.css", get(|| asset(STYLE, "text/css")))
        .route("/static/app.js", get(|| asset(SCRIPT, "text/javascript")))
        .with_state(Arc::new(config))
}

async fn asset(body: &'static str, kind: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, kind),
            // Tiny files on a LAN: always revalidate, so upgrades show at once.
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

// ---- templates -------------------------------------------------------------

#[derive(Template)]
#[template(path = "live.html")]
struct LiveTemplate<'a> {
    v: &'a Live,
    error: Option<&'a str>,
}

#[derive(Template)]
#[template(path = "home.html")]
struct HomeTemplate<'a> {
    v: &'a Live,
    error: Option<&'a str>,
}

struct FileView {
    name: String,
    url: String,
    size: String,
}

#[derive(Template)]
#[template(path = "item.html")]
struct ItemTemplate {
    title: String,
    main_url: String,
    media: Media,
    files: Vec<FileView>,
}

#[derive(Template)]
#[template(path = "missing.html")]
struct MissingTemplate;

// ---- handlers --------------------------------------------------------------

async fn home(State(config): State<AppState>) -> Result<Html<String>, Error> {
    render_home(&config, None, StatusCode::OK)
        .await
        .map(|(_, h)| h)
}

async fn render_home(
    config: &Config,
    error: Option<&str>,
    status: StatusCode,
) -> Result<(StatusCode, Html<String>), Error> {
    let snapshot = read_status(config).await?;
    let v = view::live(&snapshot);
    Ok((status, Html(HomeTemplate { v: &v, error }.render()?)))
}

async fn live_fragment(State(config): State<AppState>) -> Result<Html<String>, Error> {
    let snapshot = read_status(&config).await?;
    let v = view::live(&snapshot);
    Ok(Html(LiveTemplate { v: &v, error: None }.render()?))
}

async fn api_status(State(config): State<AppState>) -> Result<Json<seepd_edge::EdgeStatus>, Error> {
    Ok(Json(read_status(&config).await?))
}

async fn item_page(State(config): State<AppState>, Path(id): Path<i64>) -> Result<Response, Error> {
    let item = {
        let config = config.clone();
        tokio::task::spawn_blocking(move || seepd_edge::library_item(&config, id)).await??
    };
    let Some(item) = item else {
        return Ok((StatusCode::NOT_FOUND, Html(MissingTemplate.render()?)).into_response());
    };
    let files: Vec<FileView> = item
        .files
        .iter()
        .map(|(name, size)| FileView {
            url: file_url(id, name),
            name: name.clone(),
            size: ByteSize(*size).human(),
        })
        .collect();
    let (main_url, media) = files
        .first()
        .map(|f| (f.url.clone(), media_of(&f.name)))
        .unwrap_or_else(|| (String::new(), Media::Other));
    let page = ItemTemplate {
        title: item.title,
        main_url,
        media,
        files,
    };
    Ok(Html(page.render()?).into_response())
}

/// Serves a library file with range support, so video can seek.
async fn file(
    State(config): State<AppState>,
    Path((id, name)): Path<(i64, String)>,
    request: Request,
) -> Result<Response, Error> {
    let item = {
        let config = config.clone();
        tokio::task::spawn_blocking(move || seepd_edge::library_item(&config, id)).await??
    };
    // Only names the database lists for this item: never a path from the URL.
    let Some(path) = item.and_then(|item| {
        item.files
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(n, _)| item.dir.join(n))
    }) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let response = ServeFile::new(path)
        .oneshot(request)
        .await
        .map_err(|e| Error(anyhow::anyhow!("serving file: {e}")))?;
    Ok(response.into_response())
}

#[derive(Deserialize)]
struct PauseForm {
    /// `1h`, `4h`, ... or `forever`.
    #[serde(rename = "for")]
    duration: String,
}

async fn pause(
    State(config): State<AppState>,
    Form(form): Form<PauseForm>,
) -> Result<Redirect, Error> {
    let duration = match form.duration.as_str() {
        "forever" => None,
        other => Some(
            other
                .parse::<seepd_core::HumanDuration>()
                .map_err(|e| Error(e.into()))?
                .0,
        ),
    };
    blocking(&config, move |c| seepd_edge::pause(c, duration).map(drop)).await?;
    Ok(Redirect::to("/"))
}

async fn resume(State(config): State<AppState>) -> Result<Redirect, Error> {
    blocking(&config, seepd_edge::resume).await?;
    Ok(Redirect::to("/"))
}

#[derive(Deserialize)]
struct PairForm {
    ticket: String,
}

async fn pair(
    State(config): State<AppState>,
    Form(form): Form<PairForm>,
) -> Result<Response, Error> {
    let result = async {
        let ticket: PairTicket = form.ticket.parse()?;
        tokio::time::timeout(
            Duration::from_secs(30),
            seepd_edge::pair(&config, &ticket, "seepd edge"),
        )
        .await
        .map_err(|_| anyhow::anyhow!("the hub did not answer within 30 seconds"))?
    }
    .await;
    match result {
        Ok(()) => Ok(Redirect::to("/").into_response()),
        Err(err) => {
            let message = format!("Couldn't connect: {err:#}.");
            let (status, html) =
                render_home(&config, Some(&message), StatusCode::BAD_REQUEST).await?;
            Ok((status, html).into_response())
        }
    }
}

// ---- helpers ---------------------------------------------------------------

fn file_url(id: i64, name: &str) -> String {
    let mut encoded = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("/files/{id}/{encoded}")
}

async fn read_status(config: &Config) -> Result<seepd_edge::EdgeStatus, Error> {
    let config = config.clone();
    Ok(tokio::task::spawn_blocking(move || seepd_edge::status(&config)).await??)
}

async fn blocking(
    config: &Arc<Config>,
    f: impl FnOnce(&Config) -> anyhow::Result<()> + Send + 'static,
) -> Result<(), Error> {
    let config = config.clone();
    Ok(tokio::task::spawn_blocking(move || f(&config)).await??)
}

/// Any failure: logged, shown as a plain 500.
struct Error(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for Error {
    fn from(e: E) -> Self {
        Self(e.into())
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        tracing::error!("edge page error: {:#}", self.0);
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong reading the edge's data. The log has details.",
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::file_url;

    #[test]
    fn file_urls_are_percent_encoded() {
        assert_eq!(
            file_url(3, "Ep 1 (cut).webm"),
            "/files/3/Ep%201%20%28cut%29.webm"
        );
        assert_eq!(file_url(3, "café.txt"), "/files/3/caf%C3%A9.txt");
    }
}
