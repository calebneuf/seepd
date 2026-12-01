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

async fn send(
    config: &Config,
    request: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let response = seepd_web::edge_router(config.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

fn form(uri: &str) -> axum::http::request::Builder {
    Request::post(uri).header("content-type", "application/x-www-form-urlencoded")
}

fn cookie_of(headers: &axum::http::HeaderMap) -> String {
    let set = headers.get("set-cookie").unwrap().to_str().unwrap();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    set.split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn open_page_offers_a_password_and_sets_one() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let (status, body) = get(&cfg, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Set a password"));
    assert_eq!(
        get(&cfg, "/login").await.0,
        StatusCode::SEE_OTHER,
        "nothing to log in to"
    );

    let mismatch = "password=longenough1&confirm=longenough2";
    let (status, _, body) = send(&cfg, form("/password").body(Body::from(mismatch)).unwrap()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("Password not saved"));

    let good = "password=longenough1&confirm=longenough1";
    let (status, headers, _) = send(&cfg, form("/password").body(Body::from(good)).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let cookie = cookie_of(&headers);
    let (status, _, body) = send(
        &cfg,
        Request::get("/")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Log out"), "setting a password logs you in");
}

#[tokio::test]
async fn locked_page_requires_login() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    seepd_web::auth::set_password(&cfg, "correct horse").unwrap();

    let (status, headers, _) = send(&cfg, Request::get("/").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers.get("location").unwrap(), "/login");
    for uri in ["/live", "/api/status", "/files/1/a.webm"] {
        assert_eq!(get(&cfg, uri).await.0, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let pause = "for=1h";
    let (status, _, _) = send(&cfg, form("/pause").body(Body::from(pause)).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = send(
        &cfg,
        form("/password")
            .body(Body::from("password=takeover1&confirm=takeover1"))
            .unwrap(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "can't replace a set password without logging in"
    );
    assert_eq!(get(&cfg, "/static/style.css").await.0, StatusCode::OK);
    let (status, body) = get(&cfg, "/login").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("This edge is locked."));

    let wrong = "password=nope-nope";
    let (status, _, body) = send(&cfg, form("/login").body(Body::from(wrong)).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("Wrong password."));

    let right = "password=correct+horse";
    let (status, headers, _) = send(&cfg, form("/login").body(Body::from(right)).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let cookie = cookie_of(&headers);
    let (status, _, body) = send(
        &cfg,
        Request::get("/live")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Another site can't drive the page even with the browser's cookie.
    let (status, _, _) = send(
        &cfg,
        form("/pause")
            .header("cookie", &cookie)
            .header("host", "10.0.0.5:8791")
            .header("origin", "http://evil.example")
            .body(Body::from(pause))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, headers, _) = send(
        &cfg,
        form("/logout")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        headers
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
}
