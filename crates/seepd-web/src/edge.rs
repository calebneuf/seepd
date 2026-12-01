//! Routes for the edge page.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use askama::Template;
use axum::extract::{FromRef, Path, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use seepd_core::{ByteSize, Config};
use seepd_link::PairTicket;
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::auth::{self, Secrets, Throttle};
use crate::view::{self, Live, Media, media_of};

type AppState = Arc<Config>;

/// Router state: the config (what most handlers need) plus the login throttle.
#[derive(Clone)]
struct App {
    config: Arc<Config>,
    throttle: Arc<Throttle>,
}

impl FromRef<App> for Arc<Config> {
    fn from_ref(app: &App) -> Self {
        app.config.clone()
    }
}

const STYLE: &str = include_str!("../assets/style.css");
const SCRIPT: &str = include_str!("../assets/app.js");

/// Builds the edge page router.
pub fn router(config: Config) -> Router {
    let app = App {
        config: Arc::new(config),
        throttle: Arc::new(Throttle::default()),
    };
    Router::new()
        .route("/", get(home))
        .route("/login", get(login_page).post(login))
        .route("/logout", post(logout))
        .route("/password", post(set_password))
        .route("/live", get(live_fragment))
        .route("/items/{id}", get(item_page))
        .route("/files/{id}/{name}", get(file))
        .route("/pause", post(pause))
        .route("/resume", post(resume))
        .route("/pair", post(pair))
        .route("/api/status", get(api_status))
        .route("/static/style.css", get(|| asset(STYLE, "text/css")))
        .route("/static/app.js", get(|| asset(SCRIPT, "text/javascript")))
        .layer(middleware::from_fn_with_state(app.clone(), gate))
        .with_state(app)
}

/// Lets a request through if no password is set, or it carries a valid
/// session; otherwise sends pages to the login form and refuses the rest.
async fn gate(State(app): State<App>, request: Request, next: Next) -> Response {
    if request.method() == Method::POST && auth::cross_origin(request.headers()) {
        return (
            StatusCode::FORBIDDEN,
            "Refused: this request came from another site.",
        )
            .into_response();
    }
    let path = request.uri().path();
    if path.starts_with("/static/") || path == "/login" {
        return next.run(request).await;
    }
    let secrets = match secrets(&app.config).await {
        Ok(Some(s)) => s,
        Ok(None) => return next.run(request).await,
        Err(e) => return e.into_response(),
    };
    if auth::token(request.headers()).is_some_and(|t| secrets.check(t)) {
        return next.run(request).await;
    }
    if request.method() == Method::GET && (path == "/" || path.starts_with("/items/")) {
        Redirect::to("/login").into_response()
    } else {
        (StatusCode::UNAUTHORIZED, "Log in first.").into_response()
    }
}

async fn secrets(config: &Config) -> Result<Option<Secrets>, Error> {
    let config = config.clone();
    Ok(tokio::task::spawn_blocking(move || auth::load(&config)).await??)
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
    /// A password is set (show log out / change instead of "set one").
    locked: bool,
    min_len: usize,
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate<'a> {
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
    let locked = secrets(config).await?.is_some();
    let page = HomeTemplate {
        v: &v,
        error,
        locked,
        min_len: auth::MIN_LEN,
    };
    Ok((status, Html(page.render()?)))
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

// ---- login -----------------------------------------------------------------

async fn login_page(State(config): State<AppState>) -> Result<Response, Error> {
    if secrets(&config).await?.is_none() {
        return Ok(Redirect::to("/").into_response());
    }
    Ok(Html(LoginTemplate { error: None }.render()?).into_response())
}

#[derive(Deserialize)]
struct LoginForm {
    password: String,
}

fn login_refused(status: StatusCode, message: &str) -> Result<Response, Error> {
    let page = LoginTemplate {
        error: Some(message),
    };
    Ok((status, Html(page.render()?)).into_response())
}

async fn login(State(app): State<App>, Form(form): Form<LoginForm>) -> Result<Response, Error> {
    if let Some(wait) = app.throttle.locked() {
        let minutes = wait.as_secs().div_ceil(60);
        return login_refused(
            StatusCode::TOO_MANY_REQUESTS,
            &format!("Too many wrong passwords. Try again in {minutes} min."),
        );
    }
    let Some(secrets) = secrets(&app.config).await? else {
        return Ok(Redirect::to("/").into_response());
    };
    let (ok, secrets) =
        tokio::task::spawn_blocking(move || (secrets.verify(&form.password), secrets)).await?;
    if !ok {
        app.throttle.failed();
        // Slow down guessing even before the lockout.
        tokio::time::sleep(Duration::from_secs(1)).await;
        return login_refused(StatusCode::UNAUTHORIZED, "Wrong password.");
    }
    app.throttle.succeeded();
    Ok(signed_in(&secrets))
}

async fn logout() -> Response {
    (
        [(header::SET_COOKIE, auth::clear_cookie())],
        Redirect::to("/login"),
    )
        .into_response()
}

#[derive(Deserialize)]
struct PasswordForm {
    password: String,
    confirm: String,
}

/// Sets or changes the password. Reaching it at all means the request
/// passed the gate: no password yet, or logged in.
async fn set_password(
    State(config): State<AppState>,
    Form(form): Form<PasswordForm>,
) -> Result<Response, Error> {
    let result = if form.password == form.confirm {
        let config = config.clone();
        tokio::task::spawn_blocking(move || {
            auth::set_password(&config, &form.password)?;
            auth::load(&config)?.context("password did not save")
        })
        .await?
    } else {
        Err(anyhow::anyhow!("the two passwords are different"))
    };
    match result {
        Ok(secrets) => {
            tracing::info!("edge page password set");
            Ok(signed_in(&secrets))
        }
        Err(err) => {
            let message = format!("Password not saved: {err:#}.");
            let (status, html) =
                render_home(&config, Some(&message), StatusCode::BAD_REQUEST).await?;
            Ok((status, html).into_response())
        }
    }
}

/// Redirect home with a fresh session cookie.
fn signed_in(secrets: &Secrets) -> Response {
    (
        [(header::SET_COOKIE, auth::set_cookie(&secrets.issue()))],
        Redirect::to("/"),
    )
        .into_response()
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
