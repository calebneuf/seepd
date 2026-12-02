//! `jellyfin`: items in your own Jellyfin server, via its HTTP API and an
//! API key you create in its dashboard.
//!
//! Browse queries:
//! - none: recently added movies, episodes, and music
//! - text: search by name (series show up as folders)
//! - `series:<id>`: every episode of a series, in order
//!
//! Fetching downloads the original file (`/Items/{id}/Download`); pick a
//! profile to shrink it on the hub before it seeps.

use std::path::Path;

use anyhow::{Context, Result, bail};
use reqwest::{Client, RequestBuilder};
use seepd_core::ItemMeta;
use seepd_core::api::Entry;
use seepd_core::module::JellyfinModule;
use serde_json::Value;

use crate::{Fetched, http};

/// Extra fields every item query asks for.
const FIELDS: &str = "MediaSources,Overview";

const TYPES: &str = "Movie,Series,Episode,Audio,AudioBook,MusicVideo,Video";

#[derive(Debug)]
pub struct Jellyfin {
    http: Client,
    base: String,
    key: String,
    /// User name for watched status; `None` picks the first admin.
    user: Option<String>,
}

impl Jellyfin {
    pub fn new(cfg: &JellyfinModule) -> Result<Self> {
        Ok(Self {
            http: http::client()?,
            base: cfg.url.trim_end_matches('/').to_owned(),
            key: cfg.api_key.resolve().map_err(anyhow::Error::msg)?,
            user: cfg.user.clone(),
        })
    }

    fn auth(&self, req: RequestBuilder) -> RequestBuilder {
        req.header(
            "Authorization",
            format!("MediaBrowser Token=\"{}\"", self.key),
        )
    }

    /// The ID of the user whose watched status is updated.
    async fn user_id(&self) -> Result<String> {
        let reply = http::json(self.get("/Users")).await?;
        let users = reply.as_array().map_or(&[][..], Vec::as_slice);
        let found = match &self.user {
            Some(name) => users.iter().find(|u| {
                u.get("Name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            }),
            None => users.iter().find(|u| {
                u.pointer("/Policy/IsAdministrator")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            }),
        };
        let user = found.with_context(|| match &self.user {
            Some(name) => format!("Jellyfin has no user named {name:?}"),
            None => "Jellyfin has no administrator; set `user` on this module".to_owned(),
        })?;
        http::str_of(user, "Id").context("Jellyfin user without an ID")
    }

    /// Marks an item played or unplayed for the configured user.
    pub async fn set_watched(&self, id: &str, watched: bool) -> Result<()> {
        if id.contains(':') {
            bail!("{id} is a folder, not an item");
        }
        let uid = self.user_id().await?;
        let url = format!("{}/Users/{uid}/PlayedItems/{id}", self.base);
        let req = if watched {
            self.http.post(url)
        } else {
            self.http.delete(url)
        };
        http::send(self.auth(req)).await?;
        Ok(())
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.http.get(format!("{}{path}", self.base)).header(
            "Authorization",
            format!("MediaBrowser Token=\"{}\"", self.key),
        )
    }

    pub async fn list(&self, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        let limit = limit.to_string();
        let req = match query {
            Some(q) if q.starts_with("series:") => self.get("/Items").query(&[
                ("ParentId", &q["series:".len()..]),
                ("Recursive", "true"),
                ("IncludeItemTypes", "Episode"),
                ("SortBy", "ParentIndexNumber,IndexNumber"),
                ("Fields", FIELDS),
                ("Limit", &limit),
            ]),
            Some(q) => self.get("/Items").query(&[
                ("SearchTerm", q),
                ("Recursive", "true"),
                ("IncludeItemTypes", TYPES),
                ("Fields", FIELDS),
                ("Limit", &limit),
            ]),
            None => self.get("/Items").query(&[
                ("Recursive", "true"),
                (
                    "IncludeItemTypes",
                    "Movie,Episode,Audio,AudioBook,MusicVideo,Video",
                ),
                ("SortBy", "DateCreated"),
                ("SortOrder", "Descending"),
                ("Fields", FIELDS),
                ("Limit", &limit),
            ]),
        };
        let reply = http::json(req).await?;
        Ok(http::list(&reply).iter().filter_map(to_entry).collect())
    }

    pub async fn fetch(&self, id: &str, dir: &Path) -> Result<Fetched> {
        if id.starts_with("series:") {
            bail!("{id} is a series; browse it and add episodes by their IDs");
        }
        let reply =
            http::json(self.get("/Items").query(&[("Ids", id), ("Fields", FIELDS)])).await?;
        let item = http::list(&reply)
            .first()
            .with_context(|| format!("Jellyfin has no item {id:?}"))?;
        let entry = to_entry(item).context("item has no playable media")?;
        let container = item
            .pointer("/MediaSources/0/Container")
            .and_then(Value::as_str)
            .and_then(|c| c.split(',').next())
            .unwrap_or("bin");
        let fallback = format!("{}.{container}", entry.title);
        let path =
            http::download(self.get(&format!("/Items/{id}/Download")), dir, &fallback).await?;
        // Episodes get the series poster, so a show looks like one shelf.
        let art_id = http::str_of(item, "SeriesId").unwrap_or_else(|| id.to_owned());
        let cover = http::cover(
            self.get(&format!("/Items/{art_id}/Images/Primary"))
                .query(&[("maxWidth", "320"), ("quality", "80")]),
            dir,
        )
        .await;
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

/// Jellyfin ticks are 100 ns.
fn duration_of(item: &Value) -> Option<u64> {
    item.get("RunTimeTicks")
        .and_then(Value::as_u64)
        .map(|t| t / 10_000_000)
}

fn meta_of(item: &Value) -> ItemMeta {
    let num = |k: &str| {
        item.get(k)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let base = ItemMeta {
        name: http::str_of(item, "Name"),
        year: num("ProductionYear"),
        date: http::str_of(item, "PremiereDate").map(|d| d.chars().take(10).collect()),
        duration_secs: duration_of(item),
        ..ItemMeta::default()
    };
    let meta = match item.get("Type").and_then(Value::as_str).unwrap_or("") {
        "Episode" => ItemMeta {
            collection: Some("tv".into()),
            series: http::str_of(item, "SeriesName"),
            season: num("ParentIndexNumber"),
            episode: num("IndexNumber"),
            ..base
        },
        "Movie" => ItemMeta {
            collection: Some("movies".into()),
            ..base
        },
        "Audio" => ItemMeta {
            collection: Some("music".into()),
            series: http::str_of(item, "Album"),
            episode: num("IndexNumber"),
            ..base
        },
        "AudioBook" => ItemMeta {
            collection: Some("podcasts".into()),
            series: http::str_of(item, "Album"),
            episode: num("IndexNumber"),
            ..base
        },
        _ => ItemMeta {
            collection: Some("videos".into()),
            ..base
        },
    };
    meta.with_summary(http::str_of(item, "Overview").as_deref())
}

fn to_entry(item: &Value) -> Option<Entry> {
    let id = http::str_of(item, "Id")?;
    let name = http::str_of(item, "Name").unwrap_or_else(|| "Untitled".into());
    let ty = item.get("Type").and_then(Value::as_str).unwrap_or("");
    let num = |k: &str| item.get(k).and_then(Value::as_u64);
    let (id, kind, title, group) = match ty {
        "Series" => (format!("series:{id}"), "folder", name, None),
        "Episode" => {
            let series = http::str_of(item, "SeriesName");
            let code = match (num("ParentIndexNumber"), num("IndexNumber")) {
                (Some(s), Some(e)) => format!("S{s:02}E{e:02} "),
                (None, Some(e)) => format!("E{e:02} "),
                _ => String::new(),
            };
            let title = match &series {
                Some(s) => format!("{s} {code}{name}"),
                None => format!("{code}{name}"),
            };
            (id, "video", title, series)
        }
        "Movie" => {
            let title = match num("ProductionYear") {
                Some(y) => format!("{name} ({y})"),
                None => name,
            };
            (id, "video", title, None)
        }
        "Audio" | "AudioBook" => {
            let artist = http::str_of(item, "AlbumArtist");
            let title = match &artist {
                Some(a) => format!("{a} - {name}"),
                None => name,
            };
            (id, "audio", title, http::str_of(item, "Album").or(artist))
        }
        "MusicVideo" | "Video" => (id, "video", name, None),
        _ => return None,
    };
    Some(Entry {
        id,
        title,
        kind: kind.to_owned(),
        group,
        size: item.pointer("/MediaSources/0/Size").and_then(Value::as_u64),
        date: http::str_of(item, "PremiereDate").map(|d| d.chars().take(10).collect()),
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

    const KEY: &str = "test-key";

    fn authed(h: &HeaderMap) -> bool {
        h.get("authorization")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains(KEY))
    }

    async fn items(h: HeaderMap, Query(q): Query<Vec<(String, String)>>) -> impl IntoResponse {
        if !authed(&h) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let ep = json!({"Id":"e1","Name":"Pilot","Type":"Episode","SeriesName":"Demo Show",
            "ParentIndexNumber":1,"IndexNumber":2,
            "MediaSources":[{"Size":11,"Container":"mkv"}]});
        let series = json!({"Id":"s1","Name":"Demo Show","Type":"Series"});
        let items = if q.iter().any(|(k, _)| k == "SearchTerm") {
            vec![series, ep]
        } else {
            vec![ep]
        };
        axum::Json(json!({"Items": items, "TotalRecordCount": 1})).into_response()
    }

    async fn download(h: HeaderMap, AxPath(id): AxPath<String>) -> impl IntoResponse {
        if !authed(&h) || id != "e1" {
            return StatusCode::NOT_FOUND.into_response();
        }
        (
            [("content-disposition", "attachment; filename=\"Pilot.mkv\"")],
            "hello jelly",
        )
            .into_response()
    }

    async fn users(h: HeaderMap) -> impl IntoResponse {
        if !authed(&h) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        axum::Json(json!([
            {"Name": "kid", "Id": "u2", "Policy": {"IsAdministrator": false}},
            {"Name": "Admin", "Id": "u1", "Policy": {"IsAdministrator": true}}
        ]))
        .into_response()
    }

    async fn played(h: HeaderMap, AxPath((user, id)): AxPath<(String, String)>) -> StatusCode {
        if authed(&h) && user == "u1" && id == "e1" {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        }
    }

    async fn server() -> String {
        let app = Router::new()
            .route("/Items", get(items))
            .route("/Items/{id}/Download", get(download))
            .route("/Users", get(users))
            .route(
                "/Users/{user}/PlayedItems/{id}",
                axum::routing::post(played).delete(played),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        format!("http://{addr}")
    }

    fn module(url: String, key: &str) -> Jellyfin {
        Jellyfin::new(&JellyfinModule {
            name: "jf".into(),
            url,
            api_key: Secret(key.into()),
            profile: None,
            sync_watched: true,
            user: None,
        })
        .unwrap()
    }

    #[tokio::test]
    async fn browses_and_downloads() {
        let url = server().await;
        let m = module(url.clone(), KEY);

        let recent = m.list(None, 10).await.unwrap();
        assert_eq!(recent[0].title, "Demo Show S01E02 Pilot");
        assert_eq!(recent[0].size, Some(11));

        let found = m.list(Some("demo"), 10).await.unwrap();
        assert_eq!(found[0].id, "series:s1");
        assert_eq!(found[0].kind, "folder");

        let dir = tempfile::tempdir().unwrap();
        let got = m.fetch("e1", dir.path()).await.unwrap();
        assert_eq!(got.path.file_name().unwrap(), "Pilot.mkv");
        assert_eq!(std::fs::read(&got.path).unwrap(), b"hello jelly");
        assert_eq!(got.kind.as_deref(), Some("video"));
        assert_eq!(got.meta.collection.as_deref(), Some("tv"));
        assert_eq!(got.meta.series.as_deref(), Some("Demo Show"));
        assert_eq!(got.meta.episode, Some(2));
        assert!(m.fetch("series:s1", dir.path()).await.is_err());

        m.set_watched("e1", true).await.unwrap();
        m.set_watched("e1", false).await.unwrap();
        assert!(m.set_watched("nope", true).await.is_err());

        let err = module(url, "wrong").list(None, 5).await.unwrap_err();
        assert!(format!("{err:#}").contains("API key"), "{err:#}");
    }
}
