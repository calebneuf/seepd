//! `audiobookshelf`: books in your own Audiobookshelf server, via its API
//! and an API token.
//!
//! Browse queries:
//! - none: the server's book libraries as folders
//! - `library:<id>`: every book in it, A to Z
//! - text: search all book libraries
//!
//! Fetching downloads every audio file of the book in order. A book made of
//! several files (one per chapter, say) is joined into one by the hub, so it
//! plays as a single item with one resume point.

use std::path::Path;

use anyhow::{Context, Result, bail};
use reqwest::{Client, RequestBuilder};
use seepd_core::ItemMeta;
use seepd_core::api::Entry;
use seepd_core::module::AudiobookshelfModule;
use serde_json::Value;

use crate::{Fetched, http};

#[derive(Debug)]
pub struct Audiobookshelf {
    http: Client,
    base: String,
    token: String,
}

impl Audiobookshelf {
    pub fn new(cfg: &AudiobookshelfModule) -> Result<Self> {
        Ok(Self {
            http: http::client()?,
            base: cfg.url.trim_end_matches('/').to_owned(),
            token: cfg.token.resolve().map_err(anyhow::Error::msg)?,
        })
    }

    fn auth(&self, req: RequestBuilder) -> RequestBuilder {
        req.header("Authorization", format!("Bearer {}", self.token))
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.auth(self.http.get(http::join(&self.base, path)))
    }

    /// Book libraries (podcast libraries are left to the podcast module).
    async fn libraries(&self) -> Result<Vec<(String, String)>> {
        let reply = http::json(self.get("/api/libraries")).await?;
        Ok(reply
            .get("libraries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|l| l.get("mediaType").and_then(Value::as_str) == Some("book"))
            .filter_map(|l| Some((http::str_of(l, "id")?, http::str_of(l, "name")?)))
            .collect())
    }

    pub async fn list(&self, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        let size = limit.to_string();
        match query {
            None => Ok(self
                .libraries()
                .await?
                .into_iter()
                .map(|(id, name)| Entry {
                    id: format!("library:{id}"),
                    title: name,
                    kind: "folder".into(),
                    group: Some("Book library".into()),
                    size: None,
                    date: None,
                    duration_secs: None,
                })
                .collect()),
            Some(q) if q.starts_with("library:") => {
                let id = &q["library:".len()..];
                let reply = http::json(self.get(&format!("/api/libraries/{id}/items")).query(&[
                    ("limit", size.as_str()),
                    ("sort", "media.metadata.title"),
                    ("minified", "1"),
                ]))
                .await?;
                Ok(reply
                    .get("results")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(to_entry)
                    .collect())
            }
            Some(q) => {
                let mut out = Vec::new();
                for (id, _) in self.libraries().await? {
                    let reply = http::json(
                        self.get(&format!("/api/libraries/{id}/search"))
                            .query(&[("q", q), ("limit", size.as_str())]),
                    )
                    .await?;
                    out.extend(
                        reply
                            .get("book")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|b| b.get("libraryItem"))
                            .filter_map(to_entry),
                    );
                }
                out.truncate(limit);
                Ok(out)
            }
        }
    }

    pub async fn fetch(&self, id: &str, dir: &Path) -> Result<Fetched> {
        if id.contains(':') {
            bail!("{id} is a library; browse it and add books by their IDs");
        }
        let item = http::json(
            self.get(&format!("/api/items/{id}"))
                .query(&[("expanded", "1")]),
        )
        .await?;
        let entry = to_entry(&item).context("not a book")?;
        let mut files: Vec<&Value> = item
            .pointer("/media/audioFiles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|f| !f.get("exclude").and_then(Value::as_bool).unwrap_or(false))
            .collect();
        if files.is_empty() {
            bail!("{} has no audio files", entry.title);
        }
        files.sort_by_key(|f| f.get("index").and_then(Value::as_u64).unwrap_or(0));
        let mut parts = Vec::with_capacity(files.len());
        for (n, f) in files.iter().enumerate() {
            let ino = http::str_of(f, "ino").context("audio file without an ID")?;
            let ext = f
                .pointer("/metadata/ext")
                .and_then(Value::as_str)
                .unwrap_or(".mp3")
                .trim_start_matches('.');
            // Each part in its own folder: chapter files often share names.
            let part_dir = dir.join(format!("part-{n:04}"));
            tokio::fs::create_dir_all(&part_dir).await?;
            let path = http::download(
                self.get(&format!("/api/items/{id}/file/{ino}/download")),
                &part_dir,
                &format!("part.{ext}"),
            )
            .await
            .with_context(|| format!("downloading part {} of {}", n + 1, files.len()))?;
            parts.push(path);
        }
        let cover = http::cover(
            self.get(&format!("/api/items/{id}/cover"))
                .query(&[("width", "320"), ("format", "jpeg")]),
            dir,
        )
        .await;
        let meta = meta_of(&item);
        let path = parts.remove(0);
        Ok(Fetched {
            path,
            parts,
            title: entry.title,
            kind: Some("audio".into()),
            owned: true,
            meta,
            cover,
        })
    }

    /// Marks a book finished, or not, for the token's user.
    pub async fn set_watched(&self, id: &str, watched: bool) -> Result<()> {
        if id.contains(':') {
            bail!("{id} is a library, not a book");
        }
        let body = if watched {
            serde_json::json!({"isFinished": true})
        } else {
            serde_json::json!({"isFinished": false, "progress": 0, "currentTime": 0})
        };
        http::send(
            self.auth(
                self.http
                    .patch(http::join(&self.base, &format!("/api/me/progress/{id}"))),
            )
            .json(&body),
        )
        .await?;
        Ok(())
    }
}

fn metadata(item: &Value) -> Option<&Value> {
    item.pointer("/media/metadata")
}

fn author_of(item: &Value) -> Option<String> {
    let m = metadata(item)?;
    http::str_of(m, "authorName").or_else(|| {
        m.get("authors")
            .and_then(Value::as_array)?
            .first()
            .and_then(|a| http::str_of(a, "name"))
    })
}

/// "Series Name #3" or the first series of an expanded item.
fn series_of(item: &Value) -> Option<String> {
    let m = metadata(item)?;
    let name = http::str_of(m, "seriesName")
        .or_else(|| {
            m.get("series")
                .and_then(Value::as_array)?
                .first()
                .and_then(|s| http::str_of(s, "name"))
        })
        .filter(|s| !s.trim().is_empty())?;
    // Minified items say "Series #3"; keep the name only for shelving.
    Some(name.split(" #").next().unwrap_or(&name).trim().to_owned())
}

fn duration_of(item: &Value) -> Option<u64> {
    item.pointer("/media/duration")
        .and_then(Value::as_f64)
        .map(|d| d.max(0.0).round() as u64)
}

fn to_entry(item: &Value) -> Option<Entry> {
    if item.get("mediaType").and_then(Value::as_str) == Some("podcast") {
        return None;
    }
    let id = http::str_of(item, "id")?;
    let title = metadata(item)
        .and_then(|m| http::str_of(m, "title"))
        .unwrap_or_else(|| "Untitled".into());
    Some(Entry {
        id,
        title,
        kind: "audio".into(),
        group: series_of(item).or_else(|| author_of(item)),
        size: item
            .get("size")
            .and_then(Value::as_u64)
            .or_else(|| item.pointer("/media/size").and_then(Value::as_u64)),
        date: metadata(item).and_then(|m| http::str_of(m, "publishedYear")),
        duration_secs: duration_of(item),
    })
}

fn meta_of(item: &Value) -> ItemMeta {
    let m = metadata(item);
    let sequence = m
        .and_then(|m| m.get("series"))
        .and_then(Value::as_array)
        .and_then(|s| s.first())
        .and_then(|s| http::str_of(s, "sequence"))
        .and_then(|s| s.split('.').next().and_then(|n| n.trim().parse().ok()));
    ItemMeta {
        collection: Some("books".into()),
        // Shelved by series when there is one, else by author.
        series: series_of(item).or_else(|| author_of(item)),
        episode: sequence,
        name: m.and_then(|m| http::str_of(m, "title")),
        year: m
            .and_then(|m| http::str_of(m, "publishedYear"))
            .and_then(|y| y.parse().ok()),
        duration_secs: duration_of(item),
        ..ItemMeta::default()
    }
    .with_summary(m.and_then(|m| http::str_of(m, "description")).as_deref())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::extract::{Path as AxPath, Query};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, patch};
    use seepd_core::Secret;
    use serde_json::json;

    use super::*;

    fn ok(h: &HeaderMap) -> bool {
        h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer abs")
    }

    fn book() -> Value {
        json!({"id": "b1", "mediaType": "book", "size": 30,
        "media": {"duration": 3725.4,
          "metadata": {"title": "The Long Way", "authorName": "A. Writer",
                       "seriesName": "Far Roads #2", "publishedYear": "2019",
                       "series": [{"name": "Far Roads", "sequence": "2"}],
                       "description": "A trip."},
          "audioFiles": [
            {"ino": "f2", "index": 2, "metadata": {"filename": "02.mp3", "ext": ".mp3"}},
            {"ino": "f1", "index": 1, "metadata": {"filename": "01.mp3", "ext": ".mp3"}}
          ]}})
    }

    #[tokio::test]
    async fn browses_downloads_parts_in_order_and_marks_finished() {
        let progress: Arc<Mutex<Vec<Value>>> = Arc::default();
        let log = progress.clone();
        let app =
            Router::new()
                .route(
                    "/api/libraries",
                    get(|h: HeaderMap| async move {
                        if !ok(&h) {
                            return StatusCode::UNAUTHORIZED.into_response();
                        }
                        axum::Json(json!({"libraries": [
                        {"id": "L1", "name": "Books", "mediaType": "book"},
                        {"id": "L2", "name": "Pods", "mediaType": "podcast"}]}))
                        .into_response()
                    }),
                )
                .route(
                    "/api/libraries/{id}/items",
                    get(|AxPath(id): AxPath<String>| async move {
                        assert_eq!(id, "L1");
                        axum::Json(json!({"results": [book()]}))
                    }),
                )
                .route(
                    "/api/libraries/{id}/search",
                    get(|Query(q): Query<Vec<(String, String)>>| async move {
                        assert!(q.iter().any(|(k, v)| k == "q" && v == "long"));
                        axum::Json(json!({"book": [{"libraryItem": book()}]}))
                    }),
                )
                .route("/api/items/{id}", get(|| async { axum::Json(book()) }))
                .route(
                    "/api/items/{id}/file/{ino}/download",
                    get(|AxPath((_, ino)): AxPath<(String, String)>| async move {
                        format!("audio {ino}")
                    }),
                )
                .route(
                    "/api/me/progress/{id}",
                    patch(move |axum::Json(body): axum::Json<Value>| {
                        let log = log.clone();
                        async move {
                            log.lock().unwrap().push(body);
                            "{}"
                        }
                    }),
                );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let m = Audiobookshelf::new(&AudiobookshelfModule {
            name: "abs".into(),
            url: format!("http://{addr}"),
            token: Secret("abs".into()),
            profile: None,
            sync_watched: true,
        })
        .unwrap();

        let libs = m.list(None, 10).await.unwrap();
        assert_eq!(libs.len(), 1, "book libraries only");
        assert_eq!(libs[0].id, "library:L1");
        let books = m.list(Some("library:L1"), 10).await.unwrap();
        assert_eq!(books[0].id, "b1");
        assert_eq!(books[0].group.as_deref(), Some("Far Roads"));
        assert_eq!(books[0].duration_secs, Some(3725));
        assert_eq!(
            m.list(Some("long"), 10).await.unwrap()[0].title,
            "The Long Way"
        );

        let dir = tempfile::tempdir().unwrap();
        let got = m.fetch("b1", dir.path()).await.unwrap();
        assert_eq!(std::fs::read_to_string(&got.path).unwrap(), "audio f1");
        assert_eq!(got.parts.len(), 1);
        assert_eq!(std::fs::read_to_string(&got.parts[0]).unwrap(), "audio f2");
        assert_eq!(got.meta.collection.as_deref(), Some("books"));
        assert_eq!(got.meta.series.as_deref(), Some("Far Roads"));
        assert_eq!(got.meta.episode, Some(2));
        assert_eq!(got.meta.year, Some(2019));

        m.set_watched("b1", true).await.unwrap();
        assert_eq!(progress.lock().unwrap()[0], json!({"isFinished": true}));
        assert!(m.fetch("library:L1", dir.path()).await.is_err());
    }
}
