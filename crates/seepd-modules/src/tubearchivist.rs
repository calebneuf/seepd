//! `tubearchivist`: videos your own TubeArchivist server has already
//! archived, via its REST API and your API token.
//!
//! Read-only on purpose: seepd moves files that app already has. What gets
//! archived (subscriptions, the download queue) stays in that app's own UI.
//!
//! Browse queries:
//! - none, or text: newest archived videos, filtered by title or channel
//! - `channels`: subscribed channels as folders
//! - `channel:<id>`: that channel's archived videos

use std::path::Path;

use anyhow::{Context, Result, bail};
use reqwest::{Client, RequestBuilder};
use seepd_core::ItemMeta;
use seepd_core::api::Entry;
use seepd_core::module::TubeArchivistModule;
use serde_json::Value;

use crate::{Fetched, http};

/// Pages to scan when filtering by text, so a search stays bounded.
const MAX_PAGES: u32 = 10;

#[derive(Debug)]
pub struct TubeArchivist {
    http: Client,
    base: String,
    token: String,
}

impl TubeArchivist {
    pub fn new(cfg: &TubeArchivistModule) -> Result<Self> {
        Ok(Self {
            http: http::client()?,
            base: cfg.url.trim_end_matches('/').to_owned(),
            token: cfg.token.resolve().map_err(anyhow::Error::msg)?,
        })
    }

    fn get(&self, path_or_url: &str) -> RequestBuilder {
        self.http
            .get(http::join(&self.base, path_or_url))
            .header("Authorization", format!("Token {}", self.token))
    }

    pub async fn list(&self, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        if query == Some("channels") {
            let reply = http::json(self.get("/api/channel/")).await?;
            return Ok(http::list(&reply)
                .iter()
                .filter_map(|c| {
                    Some(Entry {
                        id: format!("channel:{}", http::str_of(c, "channel_id")?),
                        title: http::str_of(c, "channel_name").unwrap_or_default(),
                        kind: "folder".into(),
                        group: None,
                        size: None,
                        date: None,
                        duration_secs: None,
                    })
                })
                .collect());
        }
        let (path, filter) = match query {
            Some(q) if q.starts_with("channel:") => (
                format!("/api/channel/{}/video/", &q["channel:".len()..]),
                None,
            ),
            q => ("/api/video/".to_owned(), q),
        };
        let mut out = Vec::new();
        for page in 1..=MAX_PAGES {
            let reply = http::json(self.get(&path).query(&[("page", page)])).await?;
            let videos = http::list(&reply);
            out.extend(
                videos
                    .iter()
                    .filter_map(to_entry)
                    .filter(|e| crate::matches(filter, &[Some(&e.title), e.group.as_deref()])),
            );
            let last = reply
                .pointer("/paginate/last_page")
                .and_then(Value::as_u64)
                .is_none_or(|l| u64::from(page) >= l);
            if out.len() >= limit || videos.is_empty() || last {
                break;
            }
        }
        Ok(out)
    }

    /// Marks a video watched or unwatched.
    pub async fn set_watched(&self, id: &str, watched: bool) -> Result<()> {
        if id.contains(':') {
            bail!("{id} is a folder, not a video");
        }
        http::send(
            self.http
                .post(http::join(&self.base, "/api/watched/"))
                .header("Authorization", format!("Token {}", self.token))
                .json(&serde_json::json!({"id": id, "is_watched": watched})),
        )
        .await?;
        Ok(())
    }

    pub async fn fetch(&self, id: &str, dir: &Path) -> Result<Fetched> {
        let reply = http::json(self.get(&format!("/api/video/{id}/"))).await?;
        let video = http::data(&reply);
        let media = http::str_of(video, "media_url")
            .with_context(|| format!("video {id:?} has no media file on the server yet"))?;
        let entry = to_entry(video).context("unexpected video record")?;
        let ext = media.rsplit_once('.').map_or("mp4", |(_, e)| e);
        let fallback = format!("{}.{ext}", entry.title);
        let path = http::download(self.get(&media), dir, &fallback).await?;
        let cover = match http::str_of(video, "vid_thumb_url") {
            Some(url) => http::cover(self.get(&url), dir).await,
            None => None,
        };
        let meta = ItemMeta {
            collection: Some("socials".into()),
            series: entry.group.clone(),
            name: Some(entry.title.clone()),
            date: entry.date.as_deref().map(|d| d.chars().take(10).collect()),
            duration_secs: entry.duration_secs,
            ..ItemMeta::default()
        }
        .with_summary(http::str_of(video, "description").as_deref());
        Ok(Fetched {
            parts: Vec::new(),
            path,
            title: entry.title,
            kind: Some("video".into()),
            owned: true,
            meta,
            cover,
        })
    }
}

fn to_entry(v: &Value) -> Option<Entry> {
    Some(Entry {
        id: http::str_of(v, "youtube_id").or_else(|| http::str_of(v, "id"))?,
        title: http::str_of(v, "title").unwrap_or_else(|| "Untitled".into()),
        kind: "video".into(),
        group: v
            .pointer("/channel/channel_name")
            .and_then(Value::as_str)
            .map(str::to_owned),
        size: v.get("media_size").and_then(Value::as_u64),
        date: http::str_of(v, "published"),
        duration_secs: v.pointer("/player/duration").and_then(|d| {
            d.as_u64()
                .or_else(|| d.as_f64().map(|f| f.max(0.0).round() as u64))
        }),
    })
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::extract::{Path as AxPath, Query};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use seepd_core::Secret;
    use serde_json::json;

    use super::*;

    fn ok(h: &HeaderMap) -> bool {
        h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Token tkn")
    }

    fn video(n: u32) -> Value {
        json!({"youtube_id": format!("vid{n}"), "title": format!("Clip {n}"),
               "channel": {"channel_name": if n.is_multiple_of(2) { "Even Ch" } else { "Odd Ch" }},
               "published": "2026-11-01", "player": {"duration": 90}, "media_url": format!("/media/ch/vid{n}.mp4")})
    }

    async fn videos(h: HeaderMap, Query(q): Query<Vec<(String, u32)>>) -> impl IntoResponse {
        if !ok(&h) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let page = q.first().map_or(1, |(_, p)| *p);
        let data: Vec<_> = (0..3).map(|i| video((page - 1) * 3 + i)).collect();
        axum::Json(json!({"data": data, "paginate": {"last_page": 2}})).into_response()
    }

    async fn one(h: HeaderMap, AxPath(id): AxPath<String>) -> impl IntoResponse {
        if !ok(&h) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let n: u32 = id.trim_start_matches("vid").parse().unwrap_or(0);
        axum::Json(json!({"data": video(n)})).into_response()
    }

    async fn watched(h: HeaderMap, axum::Json(body): axum::Json<Value>) -> StatusCode {
        if ok(&h) && body == json!({"id": "vid4", "is_watched": true}) {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        }
    }

    async fn media(h: HeaderMap) -> impl IntoResponse {
        if !ok(&h) {
            return StatusCode::FORBIDDEN.into_response();
        }
        "fake video bytes".into_response()
    }

    #[tokio::test]
    async fn browses_pages_and_downloads() {
        let app = Router::new()
            .route("/api/video/", get(videos))
            .route("/api/video/{id}/", get(one))
            .route("/media/ch/{file}", get(media))
            .route("/api/watched/", axum::routing::post(watched));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });

        let m = TubeArchivist::new(&TubeArchivistModule {
            name: "ta".into(),
            url: format!("http://{addr}/"),
            token: Secret("tkn".into()),
            profile: None,
            sync_watched: true,
        })
        .unwrap();

        assert_eq!(m.list(None, 3).await.unwrap().len(), 3, "stops at limit");
        let all = m.list(None, 50).await.unwrap();
        assert_eq!(all.len(), 6, "follows pages until the last");
        let even = m.list(Some("even"), 50).await.unwrap();
        assert_eq!(even.len(), 3);
        assert_eq!(even[0].group.as_deref(), Some("Even Ch"));

        let dir = tempfile::tempdir().unwrap();
        let got = m.fetch("vid4", dir.path()).await.unwrap();
        assert_eq!(got.title, "Clip 4");
        assert_eq!(got.path.file_name().unwrap(), "vid4.mp4");
        assert_eq!(std::fs::read(&got.path).unwrap(), b"fake video bytes");
        assert_eq!(got.meta.collection.as_deref(), Some("socials"));
        assert_eq!(got.meta.series.as_deref(), Some("Even Ch"));
        assert_eq!(got.meta.duration_secs, Some(90));

        m.set_watched("vid4", true).await.unwrap();
        assert!(
            m.set_watched("vid4", false).await.is_err(),
            "mock only accepts true"
        );
        assert!(m.set_watched("channel:x", true).await.is_err());
    }
}
