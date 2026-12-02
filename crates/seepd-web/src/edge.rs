//! Routes for the edge page.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use askama::Template;
use axum::extract::{FromRef, Path, Query, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use seepd_core::api::{Catalog, Entry, ModuleInfo, ProfileInfo};
use seepd_core::{ByteSize, Config};
use seepd_edge::{HubLink, LibEntry, NewRequest, Queued, RequestStatus};
use seepd_link::PairTicket;
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::auth::{self, Secrets, Throttle};
use crate::prefs::{self, Prefs, PrefsForm, SPEEDS};
use crate::shelf::{self, Card, SHELVES, SeriesView, ShelfDef, encode, file_url};
use crate::view::{self, Live, Media, RequestRow, media_of};

type AppState = Arc<Config>;

/// Router state: the config (what most handlers need), the login throttle,
/// and the seeper's link to the hub.
#[derive(Clone)]
struct App {
    config: Arc<Config>,
    throttle: Arc<Throttle>,
    link: HubLink,
}

impl FromRef<App> for Arc<Config> {
    fn from_ref(app: &App) -> Self {
        app.config.clone()
    }
}

const STYLE: &str = include_str!("../assets/style.css");
const SCRIPT: &str = include_str!("../assets/app.js");
const PLAYER: &str = include_str!("../assets/player.js");
const MAP: &str = include_str!("../assets/map.js");

/// The map viewer's files, built in so maps need no internet.
const VENDOR: &[(&str, &str, &str)] = &[
    (
        "maplibre-gl.js",
        include_str!("../assets/vendor/maplibre-gl.js"),
        "text/javascript",
    ),
    (
        "maplibre-gl.css",
        include_str!("../assets/vendor/maplibre-gl.css"),
        "text/css",
    ),
    (
        "pmtiles.js",
        include_str!("../assets/vendor/pmtiles.js"),
        "text/javascript",
    ),
    (
        "basemaps.js",
        include_str!("../assets/vendor/basemaps.js"),
        "text/javascript",
    ),
];

/// Glyphs for map labels: (font stack, range, bytes). Latin and common
/// punctuation; other ranges come back empty (labels in other scripts
/// don't draw, the map still does).
const FONTS: &[(&str, &str, &[u8])] = &[
    (
        "Noto Sans Regular",
        "0-255",
        include_bytes!("../assets/fonts/Noto Sans Regular/0-255.pbf"),
    ),
    (
        "Noto Sans Regular",
        "256-511",
        include_bytes!("../assets/fonts/Noto Sans Regular/256-511.pbf"),
    ),
    (
        "Noto Sans Regular",
        "8192-8447",
        include_bytes!("../assets/fonts/Noto Sans Regular/8192-8447.pbf"),
    ),
    (
        "Noto Sans Medium",
        "0-255",
        include_bytes!("../assets/fonts/Noto Sans Medium/0-255.pbf"),
    ),
    (
        "Noto Sans Medium",
        "256-511",
        include_bytes!("../assets/fonts/Noto Sans Medium/256-511.pbf"),
    ),
    (
        "Noto Sans Medium",
        "8192-8447",
        include_bytes!("../assets/fonts/Noto Sans Medium/8192-8447.pbf"),
    ),
    (
        "Noto Sans Italic",
        "0-255",
        include_bytes!("../assets/fonts/Noto Sans Italic/0-255.pbf"),
    ),
    (
        "Noto Sans Italic",
        "256-511",
        include_bytes!("../assets/fonts/Noto Sans Italic/256-511.pbf"),
    ),
    (
        "Noto Sans Italic",
        "8192-8447",
        include_bytes!("../assets/fonts/Noto Sans Italic/8192-8447.pbf"),
    ),
];

async fn vendor(Path(name): Path<String>) -> Response {
    match VENDOR.iter().find(|(n, _, _)| *n == name) {
        Some((_, body, kind)) => (
            [
                (header::CONTENT_TYPE, *kind),
                // Fixed per build: cache for a day.
                (header::CACHE_CONTROL, "max-age=86400"),
            ],
            *body,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn font(Path((stack, range)): Path<(String, String)>) -> Response {
    let range = range.trim_end_matches(".pbf");
    let body: &'static [u8] = FONTS
        .iter()
        .find(|(s, r, _)| *s == stack && *r == range)
        .map_or(&[], |(_, _, b)| *b);
    (
        [
            (header::CONTENT_TYPE, "application/x-protobuf"),
            (header::CACHE_CONTROL, "max-age=86400"),
        ],
        body,
    )
        .into_response()
}

/// Most entries one browse asks the hub for. Big enough for a whole Plex
/// library A to Z in most homes; search narrows the rest.
const BROWSE_LIMIT: u32 = 200;
/// How long the page waits for the hub's catalog before using the cache.
const CATALOG_WAIT: Duration = Duration::from_secs(15);

/// Builds the edge page router with no hub link (browsing the hub is
/// unavailable; queueing still works through the seeper).
pub fn router(config: Config) -> Router {
    router_with_link(config, HubLink::new())
}

/// Builds the edge page router, browsing the hub through `link`.
pub fn router_with_link(config: Config, link: HubLink) -> Router {
    let app = App {
        config: Arc::new(config),
        throttle: Arc::new(Throttle::default()),
        link,
    };
    Router::new()
        .route("/", get(home))
        .route("/login", get(login_page).post(login))
        .route("/logout", post(logout))
        .route("/password", post(set_password))
        .route("/live", get(live_fragment))
        .route("/shelf/{key}", get(shelf_page))
        .route("/items/{id}", get(item_page))
        .route("/items/{id}/watched", post(set_watched))
        .route("/items/{id}/keep", post(set_kept))
        .route("/items/{id}/delete", post(delete_item))
        .route("/storage", post(save_storage))
        .route("/storage/delete-watched", post(delete_watched))
        .route("/files/{id}/{name}", get(file))
        .route("/get", get(get_index))
        .route("/get/{module}", get(get_module))
        .route("/queue", get(queue_page).post(queue_picks))
        .route("/queue/live", get(queue_fragment))
        .route("/queue/tidy", post(queue_tidy))
        .route("/queue/{id}/forget", post(queue_forget))
        .route("/queue/{id}/retry", post(queue_retry))
        .route("/settings", get(settings_page).post(save_settings))
        .route("/pause", post(pause))
        .route("/resume", post(resume))
        .route("/pair", post(pair))
        .route("/api/status", get(api_status))
        .route("/api/progress/{id}", post(save_progress))
        .route("/static/style.css", get(|| asset(STYLE, "text/css")))
        .route("/static/app.js", get(|| asset(SCRIPT, "text/javascript")))
        .route(
            "/static/player.js",
            get(|| asset(PLAYER, "text/javascript")),
        )
        .route("/static/map.js", get(|| asset(MAP, "text/javascript")))
        .route("/static/vendor/{name}", get(vendor))
        .route("/static/fonts/{stack}/{range}", get(font))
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
    let is_page = !(path.starts_with("/api/")
        || path.starts_with("/files/")
        || path.ends_with("/live")
        || path == "/live");
    if request.method() == Method::GET && is_page {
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

// ---- sidebar ---------------------------------------------------------------

/// One shelf link in the sidebar.
struct NavShelf {
    label: &'static str,
    href: String,
    icon: &'static str,
    count: usize,
    active: bool,
}

/// What the sidebar shows on every page.
struct Nav {
    /// `home`, a shelf key, `get`, `queue`, or `settings`.
    active: &'static str,
    shelves: Vec<NavShelf>,
    /// Requests not settled yet.
    open_requests: usize,
    /// The seeper has a live connection to the hub.
    connected: bool,
    paired: bool,
    /// Corner readout: `↓ 320 kbps`, `Paused`, ...
    speed: String,
    /// Its colour: `seeping`, `idle`, `paused`, `offline`, `stopped`.
    speed_mood: &'static str,
}

/// Everything a page needs to draw the sidebar, loaded in one go.
struct Snapshot {
    entries: Vec<LibEntry>,
    requests: Vec<RequestStatus>,
    status: seepd_edge::EdgeStatus,
}

async fn snapshot(config: &Config) -> Result<Snapshot, Error> {
    let config = config.clone();
    Ok(tokio::task::spawn_blocking(move || {
        anyhow::Ok(Snapshot {
            entries: seepd_edge::library(&config)?,
            requests: seepd_edge::requests(&config, 200)?,
            status: seepd_edge::status(&config)?,
        })
    })
    .await??)
}

fn nav(snap: &Snapshot, link: &HubLink, active: &'static str) -> Nav {
    let speed = view::speed_now(&snap.status);
    let shelves = SHELVES
        .iter()
        .filter_map(|def| {
            let items: Vec<&LibEntry> = snap
                .entries
                .iter()
                .filter(|e| shelf::shelf_of(e) == def.key)
                .collect();
            if items.is_empty() {
                return None;
            }
            // Things you can open: every video or episode, but one per
            // place for weather, since newer forecasts replace older ones.
            let count = if def.key == "forecasts" {
                let mut names: Vec<String> = items.iter().map(|e| shelf::series_of(e)).collect();
                names.sort();
                names.dedup();
                names.len()
            } else {
                items.len()
            };
            Some(NavShelf {
                label: def.label,
                href: format!("/shelf/{}", def.key),
                icon: def.icon,
                count,
                active: def.key == active,
            })
        })
        .collect();
    Nav {
        active,
        shelves,
        open_requests: snap.requests.iter().filter(|r| !r.is_settled()).count(),
        connected: link.is_connected(),
        paired: snap.status.hub.is_some(),
        speed: speed.0,
        speed_mood: speed.1,
    }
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
    nav: Nav,
    v: &'a Live,
    error: Option<&'a str>,
    resume: Vec<Card>,
    recent: Vec<Card>,
    /// A password is set; otherwise nudge towards setting one.
    locked: bool,
}

#[derive(Template)]
#[template(path = "shelf.html")]
struct ShelfTemplate {
    nav: Nav,
    shelf: &'static ShelfDef,
    cards: Vec<Card>,
    /// Socials only: `feed` (every video by date) or `channels`.
    view: &'static str,
}

/// A place on the weather page, with its forecast page to frame.
struct PlaceView {
    place: shelf::Place,
    /// The forecast page itself; empty until one arrives.
    frame: String,
}

#[derive(Template)]
#[template(path = "weather.html")]
struct WeatherTemplate {
    nav: Nav,
    shelf: &'static ShelfDef,
    places: Vec<PlaceView>,
}

#[derive(Template)]
#[template(path = "series.html")]
struct SeriesTemplate {
    nav: Nav,
    shelf: &'static ShelfDef,
    s: SeriesView,
    /// This page's URL, to come back to after marking an episode.
    here: String,
}

/// A speed in a drop-down.
struct SpeedOption {
    value: &'static str,
    selected: bool,
}

fn speed_options(current: &str) -> Vec<SpeedOption> {
    SPEEDS
        .iter()
        .map(|s| SpeedOption {
            value: s,
            selected: *s == current,
        })
        .collect()
}

/// A labelled link (quick starts on the "Get more" pages).
struct Start {
    label: &'static str,
    href: String,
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
    nav: Nav,
    id: i64,
    /// Never deleted automatically.
    kept: bool,
    /// Deleting watched items is on (show the Keep switch).
    auto_delete: bool,
    /// Page title.
    title: String,
    /// Big heading: the item's own name.
    heading: String,
    /// Series name above the heading, if any, and its page.
    series_name: Option<String>,
    series_href: String,
    /// `S01E03 · 2026-11-01 · 42 min`.
    facts: String,
    summary: Option<String>,
    main_url: String,
    cover: Option<String>,
    media: Media,
    /// Video or audio: show the player controls.
    playable: bool,
    is_video: bool,
    /// Load the map viewer.
    is_map: bool,
    files: Vec<FileView>,
    resume_at: f64,
    resume_label: String,
    watched: bool,
    next: Option<Card>,
    back_href: String,
    back_label: String,
    prefs: Prefs,
    speed_options: Vec<SpeedOption>,
}

#[derive(Template)]
#[template(path = "missing.html")]
struct MissingTemplate {
    nav: Nav,
}

/// A module on the "Get more" page.
struct ModuleCard {
    name: String,
    href: String,
    /// Inline SVG for the module kind (static markup, never user text).
    icon: &'static str,
    what: String,
    /// Quick starting points.
    starts: Vec<Start>,
}

#[derive(Template)]
#[template(path = "get.html")]
struct GetTemplate {
    nav: Nav,
    modules: Vec<ModuleCard>,
    /// Shown when the catalog came from the cache or not at all.
    note: Option<String>,
}

/// One browse result.
struct EntryRow {
    id: String,
    title: String,
    group: String,
    facts: String,
    is_folder: bool,
    folder_href: String,
    /// Bytes for the original, for the page script.
    size: u64,
    duration: u64,
    estimate: String,
    /// Already asked for: what happened to it.
    requested: Option<String>,
}

/// A profile choice on the browse page.
struct ProfileChoice {
    value: String,
    label: String,
    kbps: u32,
    selected: bool,
}

#[derive(Template)]
#[template(path = "browse.html")]
struct BrowseTemplate {
    nav: Nav,
    module: String,
    /// Inline SVG for the module kind; empty if the catalog isn't known.
    icon: &'static str,
    module_href: String,
    query: String,
    /// What the search box shows: the query, but not a folder's ID.
    search_value: String,
    heading: String,
    /// Folder title to carry through the queue form.
    folder_title: String,
    rows: Vec<EntryRow>,
    profiles: Vec<ProfileChoice>,
    starts: Vec<Start>,
    note: Option<String>,
    flash: Option<String>,
    /// Bits per second to estimate arrival times with, 0 if unknown.
    rate_bps: u64,
}

#[derive(Template)]
#[template(path = "queue.html")]
struct QueueTemplate<'a> {
    nav: Nav,
    rows: Vec<RequestRow>,
    v: &'a Live,
}

#[derive(Template)]
#[template(path = "queue_live.html")]
struct QueueLiveTemplate<'a> {
    rows: Vec<RequestRow>,
    v: &'a Live,
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsTemplate<'a> {
    nav: Nav,
    prefs: Prefs,
    speed_options: Vec<SpeedOption>,
    locked: bool,
    min_len: usize,
    hub: Option<String>,
    saved: bool,
    error: Option<&'a str>,
    /// Delete-after-watching choices: (value, label, selected).
    delete_options: Vec<Choice>,
    storage: seepd_edge::StorageSummary,
    /// Sizes in words.
    storage_bytes: String,
    watched_bytes: String,
    incoming_bytes: String,
}

/// One option in a drop-down.
struct Choice {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

/// Delete-after-watching choices; "" is never.
const DELETE_CHOICES: &[(&str, &str)] = &[
    ("", "Never: keep everything"),
    ("0", "Right after watching"),
    ("1", "1 day after watching"),
    ("3", "3 days after watching"),
    ("7", "A week after watching"),
    ("30", "A month after watching"),
];

// ---- library pages ---------------------------------------------------------

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

async fn home(State(app): State<App>) -> Result<Html<String>, Error> {
    render_home(&app, None, StatusCode::OK)
        .await
        .map(|(_, h)| h)
}

async fn render_home(
    app: &App,
    error: Option<&str>,
    status: StatusCode,
) -> Result<(StatusCode, Html<String>), Error> {
    let snap = snapshot(&app.config).await?;
    let v = view::live(&snap.status);
    let now = now();
    let locked = secrets(&app.config).await?.is_some();
    let page = HomeTemplate {
        locked,
        resume: shelf::continue_watching(&snap.entries, now),
        recent: shelf::recently_added(&snap.entries, now, 18),
        nav: nav(&snap, &app.link, "home"),
        v: &v,
        error,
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

#[derive(Deserialize)]
struct ShelfQuery {
    series: Option<String>,
    view: Option<String>,
}

async fn shelf_page(
    State(app): State<App>,
    Path(key): Path<String>,
    Query(q): Query<ShelfQuery>,
) -> Result<Response, Error> {
    let snap = snapshot(&app.config).await?;
    let Some(def) = shelf::shelf_def(&key) else {
        return missing(&snap, &app.link);
    };
    let nav = nav(&snap, &app.link, def.key);
    if let Some(series) = q.series {
        let Some(s) = shelf::series_view(&snap.entries, def, &series) else {
            return missing(&snap, &app.link);
        };
        let page = SeriesTemplate {
            here: shelf::series_url(def.key, &series),
            nav,
            shelf: def,
            s,
        };
        return Ok(Html(page.render()?).into_response());
    }
    if def.key == "forecasts" {
        let places = shelf::forecast_places(&snap.entries);
        let config = app.config.clone();
        let places = tokio::task::spawn_blocking(move || {
            places
                .into_iter()
                .map(|place| {
                    let frame = match place.latest {
                        Some(id) => seepd_edge::library_item(&config, id)?
                            .and_then(|item| {
                                item.files
                                    .iter()
                                    .find(|f| f.role != "cover")
                                    .or(item.files.first())
                                    .map(|f| file_url(id, &f.name))
                            })
                            .unwrap_or_default(),
                        None => String::new(),
                    };
                    anyhow::Ok(PlaceView { place, frame })
                })
                .collect::<anyhow::Result<Vec<_>>>()
        })
        .await??;
        let page = WeatherTemplate {
            nav,
            shelf: def,
            places,
        };
        return Ok(Html(page.render()?).into_response());
    }
    let view = match (def.key, q.view.as_deref()) {
        ("socials", Some("channels")) => "channels",
        ("socials", _) => "feed",
        _ => "",
    };
    let cards = if view == "feed" {
        shelf::feed_cards(&snap.entries, def, now())
    } else {
        shelf::shelf_cards(&snap.entries, def, now())
    };
    let page = ShelfTemplate {
        cards,
        nav,
        shelf: def,
        view,
    };
    Ok(Html(page.render()?).into_response())
}

fn missing(snap: &Snapshot, link: &HubLink) -> Result<Response, Error> {
    let page = MissingTemplate {
        nav: nav(snap, link, ""),
    };
    Ok((StatusCode::NOT_FOUND, Html(page.render()?)).into_response())
}

/// `12:34` or `1:02:03`.
fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

async fn item_page(State(app): State<App>, Path(id): Path<i64>) -> Result<Response, Error> {
    let config = app.config.clone();
    let (item, prefs, auto_delete) = tokio::task::spawn_blocking(move || {
        anyhow::Ok((
            seepd_edge::library_item(&config, id)?,
            prefs::load(&config)?,
            seepd_edge::delete_watched_after(&config)?.is_some(),
        ))
    })
    .await??;
    let snap = snapshot(&app.config).await?;
    let (Some(item), Some(entry)) = (item, snap.entries.iter().find(|e| e.id == id)) else {
        return missing(&snap, &app.link);
    };
    let shelf_key = shelf::shelf_of(entry);
    let def = shelf::shelf_def(shelf_key).unwrap_or(&SHELVES[0]);
    let files: Vec<FileView> = item
        .files
        .iter()
        .map(|f| FileView {
            url: file_url(id, &f.name),
            name: f.name.clone(),
            size: ByteSize(f.size).human(),
        })
        .collect();
    let main = item
        .files
        .iter()
        .find(|f| f.role != "cover")
        .or(item.files.first());
    let (main_url, media) = main.map_or_else(
        || (String::new(), Media::Other),
        |f| (file_url(id, &f.name), media_of(&f.name)),
    );
    let series = entry
        .meta
        .series
        .clone()
        .filter(|_| def.grouped)
        .map(|s| (shelf::series_url(def.key, &s), s));
    let (back_href, back_label) = match &series {
        Some((href, name)) => (href.clone(), name.clone()),
        None => (format!("/shelf/{}", def.key), def.label.to_owned()),
    };
    let mut facts = Vec::new();
    let code = shelf::episode_code(entry);
    if !code.is_empty() {
        facts.push(code);
    }
    if let Some(y) = entry.meta.year {
        facts.push(y.to_string());
    } else if let Some(d) = &entry.meta.date {
        facts.push(d.clone());
    }
    if let Some(d) = entry.meta.duration_secs {
        facts.push(shelf::human_duration(d));
    }
    facts.push(ByteSize(entry.size).human());
    let playback = entry.playback.as_ref();
    let resume_at = playback
        .and_then(seepd_edge::Playback::resume_at)
        .unwrap_or(0.0);
    let now = now();
    let page = ItemTemplate {
        id,
        title: match &series {
            Some((_, name)) => {
                let code = shelf::episode_code(entry);
                let sep = if code.is_empty() { "" } else { " " };
                format!("{name}{sep}{code} · {}", shelf::short_name(entry))
            }
            None => shelf::short_name(entry),
        },
        heading: if series.is_some() {
            shelf::short_name(entry)
        } else {
            item.title.clone()
        },
        series_name: series.as_ref().map(|(_, name)| name.clone()),
        series_href: series
            .as_ref()
            .map(|(href, _)| href.clone())
            .unwrap_or_default(),
        facts: facts.join(" · "),
        summary: entry.meta.summary.clone(),
        main_url,
        cover: entry.cover.as_deref().map(|c| file_url(id, c)),
        playable: matches!(media, Media::Video | Media::Audio),
        is_video: media == Media::Video,
        is_map: media == Media::Map,
        media,
        files,
        resume_label: clock(resume_at),
        resume_at,
        watched: playback.is_some_and(|p| p.finished),
        kept: entry.kept,
        auto_delete,
        next: shelf::next_in_series(&snap.entries, id).map(|e| shelf::item_card(e, now, true)),
        back_href,
        back_label,
        speed_options: speed_options(&prefs.speed),
        prefs,
        nav: nav(&snap, &app.link, shelf_key),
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
            .find(|f| f.name == name)
            .map(|f| item.dir.join(&f.name))
    }) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let is_page = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
    let response = ServeFile::new(path)
        .oneshot(request)
        .await
        .map_err(|e| Error(anyhow::anyhow!("serving file: {e}")))?;
    let mut response = response.into_response();
    if is_page {
        // Pages come from the hub: show them, never run them, even when
        // opened directly rather than in the sandboxed frame.
        response.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            header::HeaderValue::from_static(
                "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:",
            ),
        );
    }
    Ok(response)
}

#[derive(Deserialize)]
struct ProgressForm {
    position: f64,
    duration: Option<f64>,
}

/// Remembers where playback is; posted by the player every few seconds.
async fn save_progress(
    State(config): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<ProgressForm>,
) -> Result<StatusCode, Error> {
    blocking(&config, move |c| {
        seepd_edge::save_progress(c, id, form.position, form.duration)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct WatchedForm {
    watched: String,
    back: Option<String>,
}

async fn set_watched(
    State(config): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<WatchedForm>,
) -> Result<Redirect, Error> {
    let watched = form.watched == "1";
    blocking(&config, move |c| seepd_edge::set_watched(c, id, watched)).await?;
    Ok(Redirect::to(&local_path(
        form.back.as_deref(),
        &format!("/items/{id}"),
    )))
}

#[derive(Deserialize)]
struct KeepForm {
    keep: String,
}

async fn set_kept(
    State(config): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<KeepForm>,
) -> Result<Redirect, Error> {
    let keep = form.keep == "1";
    blocking(&config, move |c| seepd_edge::set_kept(c, id, keep)).await?;
    Ok(Redirect::to(&format!("/items/{id}")))
}

#[derive(Deserialize)]
struct DeleteForm {
    back: Option<String>,
}

/// Deletes a finished item's files from this edge.
async fn delete_item(
    State(config): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<DeleteForm>,
) -> Result<Redirect, Error> {
    blocking(&config, move |c| seepd_edge::delete_item(c, id).map(drop)).await?;
    Ok(Redirect::to(&local_path(form.back.as_deref(), "/")))
}

#[derive(Deserialize)]
struct StorageForm {
    /// Days after watching, or empty for never.
    delete_after: String,
}

async fn save_storage(
    State(config): State<AppState>,
    Form(form): Form<StorageForm>,
) -> Result<Redirect, Error> {
    let days = form.delete_after.trim().parse::<u32>().ok();
    blocking(&config, move |c| {
        seepd_edge::set_delete_watched_after(c, days)
    })
    .await?;
    Ok(Redirect::to("/settings?saved=1#storage"))
}

async fn delete_watched(State(config): State<AppState>) -> Result<Redirect, Error> {
    blocking(&config, |c| seepd_edge::delete_watched_now(c).map(drop)).await?;
    Ok(Redirect::to("/settings?saved=1#storage"))
}

/// `back` if it is a path on this site, else `fallback`. Stops the form
/// from being used to bounce people to other sites.
fn local_path(back: Option<&str>, fallback: &str) -> String {
    match back {
        Some(b) if b.starts_with('/') && !b.starts_with("//") && !b.contains('\\') => b.to_owned(),
        _ => fallback.to_owned(),
    }
}

// ---- getting more from the hub ----------------------------------------------

/// What a module is, in a few words, plus good starting points.
fn describe(m: &ModuleInfo) -> (String, Vec<Start>) {
    let (what, starts) = describe_kind(m);
    let base = format!("/get/{}", encode(&m.name));
    let starts = starts
        .into_iter()
        .map(|(label, q)| Start {
            label,
            href: if q.is_empty() {
                base.clone()
            } else {
                format!("{base}?q={}", encode(&q))
            },
        })
        .collect();
    (what, starts)
}

/// A small mark for each module kind. Plex gets its chevron in Plex
/// orange so it's recognisable at a glance; the rest are plain outlines.
fn module_icon(kind: &str) -> &'static str {
    match kind {
        "plex" => concat!(
            r##"<svg class="mod-icon brand" viewBox="0 0 24 24" aria-hidden="true">"##,
            r##"<rect width="24" height="24" rx="5" fill="#1f1f1f"/>"##,
            r##"<path fill="#e5a00d" stroke="none" d="M7.2 4h4.6l5 8-5 8H7.2l5-8z"/></svg>"##
        ),
        "jellyfin" => concat!(
            r#"<svg class="mod-icon" viewBox="0 0 24 24" aria-hidden="true">"#,
            r#"<path d="M12 4 3.5 19h17zM12 10l-3.5 6h7z"/></svg>"#
        ),
        "tubearchivist" => concat!(
            r#"<svg class="mod-icon" viewBox="0 0 24 24" aria-hidden="true">"#,
            r#"<path d="M3 6h18v12H3zM10 9l5 3-5 3z"/></svg>"#
        ),
        "podcast" => concat!(
            r#"<svg class="mod-icon" viewBox="0 0 24 24" aria-hidden="true">"#,
            r#"<path d="M12 3a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3zM5 11a7 7 0 0 0 14 0M12 18v3"/></svg>"#
        ),
        "audiobookshelf" => concat!(
            r#"<svg class="mod-icon" viewBox="0 0 24 24" aria-hidden="true">"#,
            r#"<path d="M4 15v-3a8 8 0 0 1 16 0v3M4 15h3v5H4zM17 15h3v5h-3z"/></svg>"#
        ),
        "forecast" => concat!(
            r#"<svg class="mod-icon" viewBox="0 0 24 24" aria-hidden="true">"#,
            r#"<path d="M7 18h10a4 4 0 0 0 0-8 6 6 0 0 0-11.6 1.6A3.3 3.3 0 0 0 7 18z"/></svg>"#
        ),
        "frigate" => concat!(
            r#"<svg class="mod-icon" viewBox="0 0 24 24" aria-hidden="true">"#,
            r#"<path d="M3 8h4l2-3h6l2 3h4v11H3zM12 17a4 4 0 1 0 0-8 4 4 0 0 0 0 8z"/></svg>"#
        ),
        "maps" => concat!(
            r#"<svg class="mod-icon" viewBox="0 0 24 24" aria-hidden="true">"#,
            r#"<path d="M3 6l6-2 6 2 6-2v14l-6 2-6-2-6 2zM9 4v14M15 6v14"/></svg>"#
        ),
        "folder" => concat!(
            r#"<svg class="mod-icon" viewBox="0 0 24 24" aria-hidden="true">"#,
            r#"<path d="M3 6h7l2 2h9v11H3z"/></svg>"#
        ),
        _ => concat!(
            r#"<svg class="mod-icon" viewBox="0 0 24 24" aria-hidden="true">"#,
            r#"<path d="M4 5h16v14H4zM7 10l3 2-3 2M12 15h5"/></svg>"#
        ),
    }
}

fn describe_kind(m: &ModuleInfo) -> (String, Vec<(&'static str, String)>) {
    match m.kind.as_str() {
        "plex" => (
            "Your Plex server".into(),
            vec![
                ("Libraries and recent", String::new()),
                ("Libraries", "sections".into()),
            ],
        ),
        "jellyfin" => (
            "Your Jellyfin server".into(),
            vec![("Recently added", String::new())],
        ),
        "tubearchivist" => (
            "Your TubeArchivist videos".into(),
            vec![
                ("Newest videos", String::new()),
                ("Channels", "channels".into()),
            ],
        ),
        "podcast" => (
            "Podcast feeds".into(),
            vec![
                ("Newest episodes", String::new()),
                ("Feeds", "feeds".into()),
            ],
        ),
        "folder" => (
            "A folder on the hub".into(),
            vec![("Everything", String::new())],
        ),
        "audiobookshelf" => (
            "Your Audiobookshelf server".into(),
            vec![("Libraries", String::new())],
        ),
        "forecast" => (
            "Weather forecasts (Open-Meteo)".into(),
            vec![("Places", String::new())],
        ),
        "maps" => (
            "Offline maps (OpenStreetMap)".into(),
            vec![("Regions", String::new())],
        ),
        "frigate" => (
            "Your Frigate cameras".into(),
            vec![("Digest and clips", String::new())],
        ),
        _ => (
            format!("{} module", m.kind),
            vec![("Everything", String::new())],
        ),
    }
}

/// The hub's catalog: fresh if the link is up, else as last seen.
async fn catalog(app: &App) -> Result<(Option<Catalog>, Option<String>), Error> {
    if app.link.is_connected() {
        match tokio::time::timeout(CATALOG_WAIT, app.link.catalog(&app.config)).await {
            Ok(Ok(c)) => return Ok((Some(c), None)),
            Ok(Err(e)) => {
                let cached = cached_catalog(&app.config).await?;
                return Ok((cached, Some(format!("Couldn't ask the hub: {e:#}."))));
            }
            Err(_) => {
                let cached = cached_catalog(&app.config).await?;
                return Ok((cached, Some("The hub is slow to answer.".to_owned())));
            }
        }
    }
    let cached = cached_catalog(&app.config).await?;
    let note = if cached.is_some() {
        "Not connected to the hub right now: this is what it offered last time. \
         Anything you pick is sent when the link is back."
    } else {
        "Not connected to the hub right now, and it hasn't been asked before. \
         Try again once the seeper is connected."
    };
    Ok((cached, Some(note.to_owned())))
}

async fn cached_catalog(config: &Config) -> Result<Option<Catalog>, Error> {
    let config = config.clone();
    Ok(tokio::task::spawn_blocking(move || seepd_edge::cached_catalog(&config)).await??)
}

async fn get_index(State(app): State<App>) -> Result<Html<String>, Error> {
    let snap = snapshot(&app.config).await?;
    let (catalog, mut note) = catalog(&app).await?;
    if snap.status.hub.is_none() {
        note = Some("Pair with a hub first (on the home page).".to_owned());
    }
    let modules = catalog
        .map(|c| c.modules)
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            let (what, starts) = describe(&m);
            ModuleCard {
                what,
                icon: module_icon(&m.kind),
                href: format!("/get/{}", encode(&m.name)),
                starts,
                name: m.name,
            }
        })
        .collect();
    let page = GetTemplate {
        nav: nav(&snap, &app.link, "get"),
        modules,
        note,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
struct BrowseQuery {
    q: Option<String>,
    /// Heading for a folder opened from a list.
    title: Option<String>,
    profile: Option<String>,
    added: Option<usize>,
    already: Option<usize>,
}

/// A request's progress in two words, for marking browse results.
fn requested_words(r: &RequestStatus) -> String {
    match (r.state.as_str(), r.hub_state.as_deref()) {
        ("queued", _) => "Picked".into(),
        (_, Some("ready")) => "Sent to you".into(),
        (_, Some("fetching" | "transforming")) => "Preparing".into(),
        _ => "Queued".into(),
    }
}

async fn get_module(
    State(app): State<App>,
    Path(module): Path<String>,
    Query(q): Query<BrowseQuery>,
) -> Result<Html<String>, Error> {
    let query = q.q.unwrap_or_default().trim().to_owned();
    // Fresh when the hub is reachable (modules and profiles may have
    // changed since), else as last seen.
    let fresh = if app.link.is_connected() {
        catalog_now(&app).await
    } else {
        None
    };
    let catalog = match fresh {
        Some(c) => c,
        None => cached_catalog(&app.config).await?.unwrap_or_default(),
    };
    let info = catalog.modules.iter().find(|m| m.name == module).cloned();

    let mut note = None;
    let entries: Vec<Entry> = if app.link.is_connected() {
        match app
            .link
            .browse(&app.config, &module, Some(&query), BROWSE_LIMIT)
            .await
        {
            Ok(e) => e,
            Err(err) => {
                note = Some(format!("The hub couldn't list this: {err:#}."));
                cached_entries(&app.config, &module, &query).await?.0
            }
        }
    } else {
        let (entries, at) = cached_entries(&app.config, &module, &query).await?;
        note = Some(match at {
            Some(at) => format!(
                "Not connected to the hub: showing what it listed {} ago. \
                 Picks are sent when the link is back.",
                seepd_core::units::human_secs(u64::try_from(now() - at).unwrap_or(0))
            ),
            None => "Not connected to the hub, and this list hasn't been fetched before.".into(),
        });
        entries
    };

    let snap = snapshot(&app.config).await?;
    let default_profile = info.as_ref().and_then(|m| m.profile.clone());
    let chosen = q.profile.filter(|p| !p.is_empty());
    let chosen_name = chosen.clone().or(default_profile.clone());
    let profile_info = |name: Option<&str>| -> Option<ProfileInfo> {
        let name = name?;
        if name == "none" {
            return None;
        }
        catalog.profiles.iter().find(|p| p.name == name).cloned()
    };
    let selected = profile_info(chosen_name.as_deref());
    let original = chosen_name.as_deref().is_none_or(|n| n == "none");

    let link_stats = snap
        .status
        .link
        .as_ref()
        .filter(|l| l.is_fresh(snap.status.now));
    let rate_bps = link_stats
        // The recent average while transferring; the cap when there is
        // none yet. The instant rate sinks toward zero when idle.
        .map(|l| {
            if l.average_bps > 0 {
                l.average_bps
            } else {
                l.ceiling_bps
            }
        })
        .filter(|r| *r > 0)
        .unwrap_or_else(|| app.config.edge.max_rate.0);

    let rows = entries
        .iter()
        .map(|e| {
            let is_folder = e.kind == "folder";
            let mut facts = Vec::new();
            if let Some(d) = &e.date {
                facts.push(d.chars().take(10).collect::<String>());
            }
            if let Some(d) = e.duration_secs {
                facts.push(shelf::human_duration(d));
            }
            if let Some(s) = e.size {
                facts.push(format!("{} original", ByteSize(s).human()));
            }
            let est = if original {
                e.size
            } else {
                selected.as_ref().and_then(|p| shelf::estimate(e, Some(p)))
            };
            let estimate = match est {
                Some(b) if !is_folder => {
                    let eta = shelf::eta_words(b, rate_bps)
                        .map(|w| format!(", {w}"))
                        .unwrap_or_default();
                    format!("≈ {}{eta}", ByteSize(b).human())
                }
                _ => String::new(),
            };
            let requested = snap
                .requests
                .iter()
                .find(|r| {
                    r.module == module
                        && r.entry_id == e.id
                        && r.state != "refused"
                        && !matches!(r.hub_state.as_deref(), Some("failed" | "cancelled"))
                })
                .map(requested_words);
            EntryRow {
                folder_href: format!(
                    "/get/{}?q={}&title={}",
                    encode(&module),
                    encode(&e.id),
                    encode(&e.title)
                ),
                id: e.id.clone(),
                title: e.title.clone(),
                group: e.group.clone().unwrap_or_default(),
                facts: facts.join(" · "),
                is_folder,
                size: e.size.unwrap_or(0),
                duration: e.duration_secs.unwrap_or(0),
                estimate,
                requested,
            }
        })
        .collect();

    let mut profiles = vec![ProfileChoice {
        value: String::new(),
        label: match &default_profile {
            Some(p) => format!("Module default ({p})"),
            None => "Module default (original)".to_owned(),
        },
        kbps: default_profile
            .as_deref()
            .and_then(|n| profile_info(Some(n)))
            .and_then(|p| p.kbps)
            .unwrap_or(0),
        selected: chosen.is_none(),
    }];
    profiles.push(ProfileChoice {
        value: "none".into(),
        label: "Original, no shrinking".into(),
        kbps: 0,
        selected: chosen.as_deref() == Some("none"),
    });
    for p in &catalog.profiles {
        profiles.push(ProfileChoice {
            value: p.name.clone(),
            label: match p.kbps {
                Some(k) => format!("{} ({}, ~{k} kbps)", p.name, p.kind),
                None => format!("{} ({})", p.name, p.kind),
            },
            kbps: p.kbps.unwrap_or(0),
            selected: chosen.as_deref() == Some(p.name.as_str()),
        });
    }

    let flash = match (q.added.unwrap_or(0), q.already.unwrap_or(0)) {
        (0, 0) => None,
        (a, 0) => Some(format!(
            "Queued {a} {}. {}",
            if a == 1 { "item" } else { "items" },
            if app.link.is_connected() {
                "The hub is on it."
            } else {
                "It goes to the hub when the link is back."
            }
        )),
        (0, b) => Some(format!("Already asked for {b}; nothing new queued.")),
        (a, b) => Some(format!("Queued {a}; {b} already asked for.")),
    };
    let folder_title = q.title.unwrap_or_default().trim().to_owned();
    let heading = match (
        Some(folder_title.clone()).filter(|t| !t.is_empty()),
        query.is_empty(),
    ) {
        (Some(title), _) => title,
        (None, true) => module.clone(),
        (None, false) => format!("“{query}”"),
    };
    let page = BrowseTemplate {
        icon: info.as_ref().map_or("", |m| module_icon(&m.kind)),
        starts: info.as_ref().map(|m| describe(m).1).unwrap_or_default(),
        nav: nav(&snap, &app.link, "get"),
        module_href: format!("/get/{}", encode(&module)),
        search_value: if folder_title.is_empty() {
            query.clone()
        } else {
            String::new()
        },
        module,
        query,
        heading,
        folder_title,
        rows,
        profiles,
        note,
        flash,
        rate_bps,
    };
    Ok(Html(page.render()?))
}

async fn catalog_now(app: &App) -> Option<Catalog> {
    tokio::time::timeout(CATALOG_WAIT, app.link.catalog(&app.config))
        .await
        .ok()?
        .ok()
}

async fn cached_entries(
    config: &Config,
    module: &str,
    query: &str,
) -> Result<(Vec<Entry>, Option<i64>), Error> {
    let config = config.clone();
    let (module, query) = (module.to_owned(), query.to_owned());
    let cached = tokio::task::spawn_blocking(move || {
        seepd_edge::cached_browse(&config, &module, Some(&query))
    })
    .await??;
    Ok(match cached {
        Some((e, at)) => (e, Some(at)),
        None => (Vec::new(), None),
    })
}

/// Queues the ticked entries. The form names them by ID; titles and sizes
/// come from the cached browse answer, never from the form.
async fn queue_picks(
    State(app): State<App>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, Error> {
    let field = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let module = field("module");
    let query = field("q");
    let profile = field("profile");
    let picks: Vec<&str> = fields
        .iter()
        .filter(|(k, _)| k == "pick")
        .map(|(_, v)| v.as_str())
        .collect();
    if module.is_empty() {
        return Ok(Redirect::to("/get").into_response());
    }
    let (entries, _) = cached_entries(&app.config, &module, &query).await?;
    let catalog = cached_catalog(&app.config).await?.unwrap_or_default();
    let info = catalog.modules.iter().find(|m| m.name == module);
    let effective = if profile.is_empty() {
        info.and_then(|m| m.profile.clone())
    } else {
        Some(profile.clone())
    };
    let pinfo = effective
        .as_deref()
        .filter(|p| *p != "none")
        .and_then(|p| catalog.profiles.iter().find(|x| x.name == p));
    let new: Vec<NewRequest> = entries
        .iter()
        .filter(|e| e.kind != "folder" && picks.contains(&e.id.as_str()))
        .map(|e| NewRequest {
            module: module.clone(),
            entry_id: e.id.clone(),
            title: e.title.clone(),
            kind: e.kind.clone(),
            group: e.group.clone(),
            profile: (!profile.is_empty()).then(|| profile.clone()),
            estimate_bytes: if effective.as_deref().is_none_or(|p| p == "none") {
                e.size
            } else {
                pinfo.and_then(|p| shelf::estimate(e, Some(p)))
            },
        })
        .collect();
    let outcome = {
        let config = app.config.clone();
        tokio::task::spawn_blocking(move || seepd_edge::queue(&config, &new)).await??
    };
    let added = outcome
        .iter()
        .filter(|o| matches!(o, Queued::Added(_)))
        .count();
    let already = outcome.len() - added;
    if added > 0 {
        app.link.wake();
    }
    let mut back = format!("/get/{}?added={added}&already={already}", encode(&module));
    if !query.is_empty() {
        back.push_str(&format!("&q={}", encode(&query)));
    }
    let title = field("title");
    if !title.is_empty() {
        back.push_str(&format!("&title={}", encode(&title)));
    }
    if !profile.is_empty() {
        back.push_str(&format!("&profile={}", encode(&profile)));
    }
    Ok(Redirect::to(&back).into_response())
}

async fn queue_page(State(app): State<App>) -> Result<Html<String>, Error> {
    let snap = snapshot(&app.config).await?;
    let v = view::live(&snap.status);
    let page = QueueTemplate {
        rows: view::request_rows(&snap.requests, app.link.is_connected()),
        nav: nav(&snap, &app.link, "queue"),
        v: &v,
    };
    Ok(Html(page.render()?))
}

async fn queue_fragment(State(app): State<App>) -> Result<Html<String>, Error> {
    let snap = snapshot(&app.config).await?;
    let v = view::live(&snap.status);
    let page = QueueLiveTemplate {
        rows: view::request_rows(&snap.requests, app.link.is_connected()),
        v: &v,
    };
    Ok(Html(page.render()?))
}

async fn queue_forget(
    State(config): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Redirect, Error> {
    blocking(&config, move |c| {
        seepd_edge::forget_request(c, id).map(drop)
    })
    .await?;
    Ok(Redirect::to("/queue"))
}

async fn queue_retry(State(app): State<App>, Path(id): Path<i64>) -> Result<Redirect, Error> {
    blocking(&app.config, move |c| {
        seepd_edge::retry_request(c, id).map(drop)
    })
    .await?;
    app.link.wake();
    Ok(Redirect::to("/queue"))
}

async fn queue_tidy(State(config): State<AppState>) -> Result<Redirect, Error> {
    blocking(&config, |c| {
        seepd_edge::forget_settled_requests(c).map(drop)
    })
    .await?;
    Ok(Redirect::to("/queue"))
}

// ---- settings --------------------------------------------------------------

#[derive(Deserialize)]
struct SettingsQuery {
    saved: Option<String>,
}

async fn settings_page(
    State(app): State<App>,
    Query(q): Query<SettingsQuery>,
) -> Result<Html<String>, Error> {
    render_settings(&app, q.saved.is_some(), None, StatusCode::OK)
        .await
        .map(|(_, h)| h)
}

async fn render_settings(
    app: &App,
    saved: bool,
    error: Option<&str>,
    status: StatusCode,
) -> Result<(StatusCode, Html<String>), Error> {
    let snap = snapshot(&app.config).await?;
    let prefs = {
        let config = app.config.clone();
        tokio::task::spawn_blocking(move || prefs::load(&config)).await??
    };
    let locked = secrets(&app.config).await?.is_some();
    let (policy, storage) = {
        let config = app.config.clone();
        tokio::task::spawn_blocking(move || {
            anyhow::Ok((
                seepd_edge::delete_watched_after(&config)?,
                seepd_edge::storage_summary(&config)?,
            ))
        })
        .await??
    };
    let current = policy.map(|d| d.to_string()).unwrap_or_default();
    let page = SettingsTemplate {
        delete_options: DELETE_CHOICES
            .iter()
            .map(|(value, label)| Choice {
                value,
                label,
                selected: *value == current,
            })
            .collect(),
        storage_bytes: ByteSize(storage.bytes).human(),
        watched_bytes: ByteSize(storage.watched_bytes).human(),
        incoming_bytes: ByteSize(storage.incoming_bytes).human(),
        storage,
        nav: nav(&snap, &app.link, "settings"),
        speed_options: speed_options(&prefs.speed),
        prefs,
        locked,
        min_len: auth::MIN_LEN,
        hub: snap.status.hub.clone(),
        saved,
        error,
    };
    Ok((status, Html(page.render()?)))
}

async fn save_settings(
    State(config): State<AppState>,
    Form(form): Form<PrefsForm>,
) -> Result<Redirect, Error> {
    blocking(&config, move |c| prefs::save(c, &form)).await?;
    Ok(Redirect::to("/settings?saved=1"))
}

// ---- link controls ---------------------------------------------------------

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

async fn pair(State(app): State<App>, Form(form): Form<PairForm>) -> Result<Response, Error> {
    let result = async {
        let ticket: PairTicket = form.ticket.parse()?;
        tokio::time::timeout(
            Duration::from_secs(30),
            seepd_edge::pair(&app.config, &ticket, "seepd edge"),
        )
        .await
        .map_err(|_| anyhow::anyhow!("the hub did not answer within 30 seconds"))?
    }
    .await;
    match result {
        Ok(()) => Ok(Redirect::to("/").into_response()),
        Err(err) => {
            let message = format!("Couldn't connect: {err:#}.");
            let (status, html) = render_home(&app, Some(&message), StatusCode::BAD_REQUEST).await?;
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
    Ok(signed_in(&secrets, "/"))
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
    State(app): State<App>,
    Form(form): Form<PasswordForm>,
) -> Result<Response, Error> {
    let result = if form.password == form.confirm {
        let config = app.config.clone();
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
            Ok(signed_in(&secrets, "/settings"))
        }
        Err(err) => {
            let message = format!("Password not saved: {err:#}.");
            let (status, html) =
                render_settings(&app, false, Some(&message), StatusCode::BAD_REQUEST).await?;
            Ok((status, html).into_response())
        }
    }
}

/// Redirect to `to` with a fresh session cookie.
fn signed_in(secrets: &Secrets, to: &str) -> Response {
    (
        [(header::SET_COOKIE, auth::set_cookie(&secrets.issue()))],
        Redirect::to(to),
    )
        .into_response()
}

// ---- helpers ---------------------------------------------------------------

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
    use super::{clock, local_path};

    #[test]
    fn clocks() {
        assert_eq!(clock(75.4), "1:15");
        assert_eq!(clock(3723.0), "1:02:03");
    }

    #[test]
    fn back_links_stay_on_this_site() {
        assert_eq!(local_path(Some("/shelf/tv"), "/x"), "/shelf/tv");
        assert_eq!(local_path(Some("//evil.example"), "/x"), "/x");
        assert_eq!(local_path(Some("https://evil.example"), "/x"), "/x");
        assert_eq!(local_path(None, "/x"), "/x");
    }
}
