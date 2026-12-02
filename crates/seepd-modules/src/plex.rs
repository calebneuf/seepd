//! `plex`: items in your own Plex Media Server, via its HTTP API and your
//! `X-Plex-Token`.
//!
//! Browse queries:
//! - none: the server's libraries (Movies, TV Shows, ...) as folders, then
//!   recently added
//! - `sections`: just the libraries
//! - `section:<key>`: everything in one library, A to Z (shows and artists
//!   come back as folders)
//! - text: search (shows and seasons come back as folders)
//! - `show:<key>` / `season:<key>`: every episode (or track) in it, in order
//!
//! Fetching downloads the original part file; pick a profile to shrink it
//! on the hub before it seeps. Use the server's LAN address
//! (`http://<ip>:32400`), not plex.tv.

use std::path::Path;

use anyhow::{Context, Result, bail};
use reqwest::{Client, RequestBuilder};
use seepd_core::ItemMeta;
use seepd_core::api::Entry;
use seepd_core::module::PlexModule;
use serde_json::Value;

use crate::{Fetched, http};

#[derive(Debug)]
pub struct Plex {
    http: Client,
    base: String,
    token: String,
}

impl Plex {
    pub fn new(cfg: &PlexModule) -> Result<Self> {
        Ok(Self {
            http: http::client()?,
            base: cfg.url.trim_end_matches('/').to_owned(),
            token: cfg.token.resolve().map_err(anyhow::Error::msg)?,
        })
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.http
            .get(http::join(&self.base, path))
            .header("X-Plex-Token", &self.token)
            .header("Accept", "application/json")
            .header("X-Plex-Product", "seepd")
            .header("X-Plex-Client-Identifier", "seepd-hub")
    }

    pub async fn list(&self, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        let size = limit.to_string();
        let leaves = |key: &str| format!("/library/metadata/{key}/allLeaves");
        let reply = match query {
            Some(q) if q.starts_with("show:") => http::json(self.get(&leaves(&q[5..]))).await?,
            Some(q) if q.starts_with("season:") => {
                http::json(self.get(&format!("/library/metadata/{}/children", &q[7..]))).await?
            }
            Some("sections") => return self.sections().await,
            Some(q) if q.starts_with("section:") => {
                http::json(
                    self.get(&format!("/library/sections/{}/all", &q["section:".len()..]))
                        .query(&[
                            ("sort", "titleSort"),
                            ("X-Plex-Container-Start", "0"),
                            ("X-Plex-Container-Size", &size),
                        ]),
                )
                .await?
            }
            Some(q) => {
                let reply = http::json(
                    self.get("/hubs/search")
                        .query(&[("query", q), ("limit", &size)]),
                )
                .await?;
                // Search answers in hubs (Movies, Shows, Episodes, ...).
                let items: Vec<Entry> = container(&reply, "Hub")
                    .iter()
                    .flat_map(|hub| {
                        hub.get("Metadata")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                    })
                    .filter_map(to_entry)
                    .collect();
                return Ok(items);
            }
            None => {
                let mut out = self.sections().await?;
                let recent = http::json(self.get("/library/recentlyAdded").query(&[
                    ("X-Plex-Container-Start", "0"),
                    ("X-Plex-Container-Size", &size),
                ]))
                .await?;
                out.extend(container(&recent, "Metadata").iter().filter_map(to_entry));
                return Ok(out);
            }
        };
        Ok(container(&reply, "Metadata")
            .iter()
            .filter_map(to_entry)
            .collect())
    }

    /// The server's libraries that hold something seepd can fetch.
    async fn sections(&self) -> Result<Vec<Entry>> {
        let reply = http::json(self.get("/library/sections")).await?;
        Ok(container(&reply, "Directory")
            .iter()
            .filter_map(|d| {
                let what = match d.get("type").and_then(Value::as_str)? {
                    "movie" => "Movies",
                    "show" => "TV",
                    "artist" => "Music",
                    _ => return None,
                };
                Some(Entry {
                    id: format!("section:{}", http::str_of(d, "key")?),
                    title: http::str_of(d, "title").unwrap_or_else(|| what.to_owned()),
                    kind: "folder".into(),
                    group: Some(format!("{what} library")),
                    size: None,
                    date: None,
                    duration_secs: None,
                })
            })
            .collect())
    }

    /// Marks an item played or unplayed for the token's user.
    pub async fn set_watched(&self, key: &str, watched: bool) -> Result<()> {
        if key.contains(':') {
            bail!("{key} is a folder, not an item");
        }
        let path = if watched {
            "/:/scrobble"
        } else {
            "/:/unscrobble"
        };
        http::send(
            self.get(path)
                .query(&[("key", key), ("identifier", "com.plexapp.plugins.library")]),
        )
        .await?;
        Ok(())
    }

    pub async fn fetch(&self, key: &str, dir: &Path) -> Result<Fetched> {
        if key.contains(':') {
            bail!("{key} is a folder; browse it and add items by their IDs");
        }
        let reply = http::json(self.get(&format!("/library/metadata/{key}"))).await?;
        let item = container(&reply, "Metadata")
            .first()
            .with_context(|| format!("Plex has no item {key:?}"))?;
        let entry = to_entry(item).context("item has no playable media")?;
        let part = item
            .pointer("/Media/0/Part/0")
            .context("item has no media file")?;
        let part_key = http::str_of(part, "key").context("media part has no key")?;
        let ext = http::str_of(part, "container")
            .or_else(|| part_key.rsplit_once('.').map(|(_, e)| e.to_owned()))
            .unwrap_or_else(|| "bin".into());
        let fallback = format!("{}.{ext}", entry.title);
        let path = http::download(
            self.get(&part_key).query(&[("download", "1")]),
            dir,
            &fallback,
        )
        .await?;
        // Episodes get the show's poster, so a series looks like one shelf.
        let art = http::str_of(item, "grandparentThumb")
            .filter(|_| item.get("type").and_then(Value::as_str) == Some("episode"))
            .or_else(|| http::str_of(item, "thumb"));
        let cover = match art {
            Some(art) => {
                let req = self.get("/photo/:/transcode").query(&[
                    ("width", "320"),
                    ("height", "480"),
                    ("minSize", "1"),
                    ("upscale", "0"),
                    ("url", art.as_str()),
                ]);
                http::cover(req, dir).await
            }
            None => None,
        };
        Ok(Fetched {
            parts: Vec::new(),
            path,
            title: entry.title,
            kind: Some(entry.kind),
            owned: true,
            meta: meta_of(item),
            cover,
        })
    }
}

fn meta_of(item: &Value) -> ItemMeta {
    let num = |k: &str| {
        item.get(k)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let base = ItemMeta {
        name: http::str_of(item, "title"),
        year: num("year"),
        date: http::str_of(item, "originallyAvailableAt"),
        duration_secs: duration_of(item),
        ..ItemMeta::default()
    };
    let meta = match item.get("type").and_then(Value::as_str).unwrap_or("") {
        "episode" => ItemMeta {
            collection: Some("tv".into()),
            series: http::str_of(item, "grandparentTitle"),
            season: num("parentIndex"),
            episode: num("index"),
            ..base
        },
        "movie" => ItemMeta {
            collection: Some("movies".into()),
            ..base
        },
        "track" => ItemMeta {
            collection: Some("music".into()),
            series: http::str_of(item, "parentTitle"),
            episode: num("index"),
            ..base
        },
        _ => ItemMeta {
            collection: Some("videos".into()),
            ..base
        },
    };
    meta.with_summary(http::str_of(item, "summary").as_deref())
}

/// Plex durations are milliseconds.
fn duration_of(item: &Value) -> Option<u64> {
    item.get("duration")
        .and_then(Value::as_u64)
        .map(|ms| ms / 1000)
}

/// `MediaContainer.<field>` as a slice.
fn container<'a>(reply: &'a Value, field: &str) -> &'a [Value] {
    reply
        .pointer(&format!("/MediaContainer/{field}"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn to_entry(item: &Value) -> Option<Entry> {
    let key = http::str_of(item, "ratingKey")?;
    let title = http::str_of(item, "title").unwrap_or_else(|| "Untitled".into());
    let num = |k: &str| item.get(k).and_then(Value::as_u64);
    let grandparent = http::str_of(item, "grandparentTitle");
    let (id, kind, title, group) = match item.get("type").and_then(Value::as_str)? {
        "show" | "artist" => (format!("show:{key}"), "folder", title, None),
        "album" => (
            format!("season:{key}"),
            "folder",
            title,
            http::str_of(item, "parentTitle"),
        ),
        "season" => {
            let show = http::str_of(item, "parentTitle");
            let t = match &show {
                Some(s) => format!("{s} {title}"),
                None => title,
            };
            (format!("season:{key}"), "folder", t, show)
        }
        "episode" => {
            let code = match (num("parentIndex"), num("index")) {
                (Some(s), Some(e)) => format!("S{s:02}E{e:02} "),
                _ => String::new(),
            };
            let t = match &grandparent {
                Some(s) => format!("{s} {code}{title}"),
                None => format!("{code}{title}"),
            };
            (key, "video", t, grandparent)
        }
        "movie" => {
            let t = match num("year") {
                Some(y) => format!("{title} ({y})"),
                None => title,
            };
            (key, "video", t, None)
        }
        "track" => {
            let t = match &grandparent {
                Some(a) => format!("{a} - {title}"),
                None => title,
            };
            (
                key,
                "audio",
                t,
                http::str_of(item, "parentTitle").or(grandparent),
            )
        }
        "clip" => (key, "video", title, None),
        _ => return None,
    };
    Some(Entry {
        id,
        title,
        kind: kind.to_owned(),
        group,
        size: item.pointer("/Media/0/Part/0/size").and_then(Value::as_u64),
        date: http::str_of(item, "originallyAvailableAt"),
        duration_secs: duration_of(item),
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
        h.get("x-plex-token").and_then(|v| v.to_str().ok()) == Some("ptok")
    }

    fn episode() -> Value {
        json!({"ratingKey":"101","type":"episode","title":"Pilot","grandparentTitle":"Demo Show",
               "parentIndex":1,"index":3,
               "Media":[{"Part":[{"key":"/library/parts/9/1/file.mkv","size":10,"container":"mkv"}]}]})
    }

    async fn recent(h: HeaderMap) -> impl IntoResponse {
        if !ok(&h) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        axum::Json(json!({"MediaContainer":{"Metadata":[episode()]}})).into_response()
    }

    async fn search(h: HeaderMap) -> impl IntoResponse {
        if !ok(&h) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        axum::Json(json!({"MediaContainer":{"Hub":[
            {"type":"show","Metadata":[{"ratingKey":"7","type":"show","title":"Demo Show"}]},
            {"type":"episode","Metadata":[episode()]},
            {"type":"actor"}
        ]}}))
        .into_response()
    }

    async fn meta(h: HeaderMap, AxPath(key): AxPath<String>) -> impl IntoResponse {
        if !ok(&h) || key != "101" {
            return StatusCode::NOT_FOUND.into_response();
        }
        axum::Json(json!({"MediaContainer":{"Metadata":[episode()]}})).into_response()
    }

    async fn sections(h: HeaderMap) -> impl IntoResponse {
        if !ok(&h) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        axum::Json(json!({"MediaContainer":{"Directory":[
            {"key":"1","title":"Movies","type":"movie"},
            {"key":"2","title":"TV Shows","type":"show"},
            {"key":"3","title":"Photos","type":"photo"}
        ]}}))
        .into_response()
    }

    async fn section_all(h: HeaderMap, AxPath(key): AxPath<String>) -> impl IntoResponse {
        if !ok(&h) || key != "2" {
            return StatusCode::NOT_FOUND.into_response();
        }
        axum::Json(json!({"MediaContainer":{"Metadata":[
            {"ratingKey":"7","type":"show","title":"Demo Show"}
        ]}}))
        .into_response()
    }

    async fn scrobble(h: HeaderMap, Query(q): Query<Vec<(String, String)>>) -> impl IntoResponse {
        let has = |k: &str, v: &str| q.iter().any(|(a, b)| a == k && b == v);
        if ok(&h) && has("key", "101") && has("identifier", "com.plexapp.plugins.library") {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        }
    }

    async fn part(h: HeaderMap) -> impl IntoResponse {
        if !ok(&h) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        "plex bytes".into_response()
    }

    #[tokio::test]
    async fn browses_searches_and_downloads() {
        // Plex's own paths start with `/:/`.
        let app = Router::new()
            .without_v07_checks()
            .route("/library/recentlyAdded", get(recent))
            .route("/library/sections", get(sections))
            .route("/:/scrobble", get(scrobble))
            .route("/:/unscrobble", get(scrobble))
            .route("/library/sections/{key}/all", get(section_all))
            .route("/hubs/search", get(search))
            .route("/library/metadata/{key}", get(meta))
            .route("/library/parts/9/1/file.mkv", get(part));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let m = Plex::new(&PlexModule {
            name: "plex".into(),
            url: format!("http://{addr}"),
            token: Secret("ptok".into()),
            profile: None,
            sync_watched: true,
        })
        .unwrap();

        let home = m.list(None, 10).await.unwrap();
        assert_eq!(home[0].id, "section:1", "libraries first");
        assert_eq!(home[1].title, "TV Shows");
        assert_eq!(home[1].kind, "folder");
        assert_eq!(
            home[2].title, "Demo Show S01E03 Pilot",
            "then recently added"
        );
        assert_eq!(home[2].size, Some(10));
        assert_eq!(
            m.list(Some("sections"), 10).await.unwrap().len(),
            2,
            "no photos"
        );
        let shows = m.list(Some("section:2"), 10).await.unwrap();
        assert_eq!(shows[0].id, "show:7");

        let found = m.list(Some("demo"), 10).await.unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "show:7");
        assert_eq!(found[0].kind, "folder");

        let dir = tempfile::tempdir().unwrap();
        let got = m.fetch("101", dir.path()).await.unwrap();
        assert_eq!(std::fs::read(&got.path).unwrap(), b"plex bytes");
        assert_eq!(got.path.file_name().unwrap(), "file.mkv");
        assert_eq!(got.meta.collection.as_deref(), Some("tv"));
        assert_eq!(got.meta.series.as_deref(), Some("Demo Show"));
        assert_eq!((got.meta.season, got.meta.episode), (Some(1), Some(3)));
        assert_eq!(got.meta.name.as_deref(), Some("Pilot"));
        assert!(got.cover.is_none(), "no art, no cover");
        assert!(m.fetch("show:7", dir.path()).await.is_err());

        m.set_watched("101", true).await.unwrap();
        m.set_watched("101", false).await.unwrap();
        assert!(m.set_watched("102", true).await.is_err());
        assert!(m.set_watched("show:7", true).await.is_err());
    }
}
