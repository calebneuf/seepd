//! HTTP-level checks of the edge page, without a network.

#![allow(clippy::unwrap_used)]

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use seepd_core::Config;
use tower::ServiceExt;

fn config(root: &std::path::Path) -> Config {
    let mut config = Config::default();
    config.general.data_dir = root.to_path_buf();
    config
}

async fn get(config: &Config, uri: &str) -> (StatusCode, String) {
    let response = seepd_web::edge_router(config.clone())
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn unpaired_edge_shows_pairing_form() {
    let tmp = tempfile::tempdir().unwrap();
    let (status, body) = get(&config(tmp.path()), "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Not connected to a hub yet."));
    assert!(body.contains(r#"action="/pair""#));
    assert!(body.contains(r#"<script src="/static/app.js" defer>"#));
}

#[tokio::test]
async fn assets_are_embedded() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let (status, css) = get(&cfg, "/static/style.css").await;
    assert_eq!(status, StatusCode::OK);
    assert!(css.contains("--basalt"));
    let (status, js) = get(&cfg, "/static/app.js").await;
    assert_eq!(status, StatusCode::OK);
    assert!(js.contains("patchChildren"));
}

#[tokio::test]
async fn files_are_only_served_from_the_database_listing() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    // Something juicy next to the library that must never be reachable.
    std::fs::create_dir_all(tmp.path().join("edge")).unwrap();
    std::fs::write(tmp.path().join("edge").join("node.key"), [7u8; 32]).unwrap();
    for uri in [
        "/files/1/..%2F..%2Fnode.key",
        "/files/1/%2E%2E%2Fnode.key",
        "/files/1/node.key",
        "/files/999/anything.webm",
        "/items/999",
    ] {
        let (status, body) = get(&cfg, uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!body.as_bytes().contains(&7u8), "{uri} leaked bytes");
    }
}

#[tokio::test]
async fn status_api_is_json() {
    let tmp = tempfile::tempdir().unwrap();
    let (status, body) = get(&config(tmp.path()), "/api/status").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.starts_with('{') && body.contains(r#""hub":null"#),
        "{body}"
    );
}
