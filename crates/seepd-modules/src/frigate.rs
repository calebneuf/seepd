//! `frigate`: recent events from your own Frigate NVR.
//!
//! Browse:
//! - none: the digest (all events of the last `days`, one small page with
//!   every snapshot built in), then recent events that have a clip
//! - text: events whose camera, label, or zone contains it
//!
//! Fetch `digest` for the page, or an event ID for its clip. The hub makes
//! a fresh digest every `refresh`, and the edge keeps only the newest.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use reqwest::{Client, RequestBuilder};
use seepd_core::ItemMeta;
use seepd_core::api::Entry;
use seepd_core::module::FrigateModule;
use serde_json::Value;

use crate::{Fetched, http};

/// Biggest snapshot built into a digest; bigger ones are left out.
const MAX_THUMB: usize = 60 * 1024;

#[derive(Debug)]
pub struct Frigate {
    http: Client,
    base: String,
    token: Option<String>,
    days: u32,
    cameras: Vec<String>,
    labels: Vec<String>,
    max_events: u32,
}

/// One event, as the digest and the lists need it.
#[derive(Debug, Clone)]
struct Event {
    id: String,
    camera: String,
    label: String,
    sub_label: Option<String>,
    start: f64,
    end: Option<f64>,
    zones: Vec<String>,
    score: Option<f64>,
    has_clip: bool,
    thumbnail: Option<String>,
}

impl Frigate {
    pub fn new(cfg: &FrigateModule) -> Result<Self> {
        Ok(Self {
            http: http::client()?,
            base: cfg.url.trim_end_matches('/').to_owned(),
            token: cfg
                .token
                .as_ref()
                .map(|t| t.resolve().map_err(anyhow::Error::msg))
                .transpose()?,
            days: cfg.days.max(1),
            cameras: cfg.cameras.clone(),
            labels: cfg.labels.clone(),
            max_events: cfg.max_events.clamp(1, 500),
        })
    }

    fn get(&self, path: &str) -> RequestBuilder {
        let req = self.http.get(http::join(&self.base, path));
        match &self.token {
            Some(t) => req.header("Authorization", format!("Bearer {t}")),
            None => req,
        }
    }

    async fn events(&self, thumbnails: bool) -> Result<Vec<Event>> {
        let after = jiff::Timestamp::now().as_second() - i64::from(self.days) * 86_400;
        let mut query = vec![
            ("after", after.to_string()),
            ("limit", self.max_events.to_string()),
            (
                "include_thumbnails",
                if thumbnails { "1" } else { "0" }.to_owned(),
            ),
        ];
        if !self.cameras.is_empty() {
            query.push(("cameras", self.cameras.join(",")));
        }
        if !self.labels.is_empty() {
            query.push(("labels", self.labels.join(",")));
        }
        let reply = http::json(self.get("/api/events").query(&query)).await?;
        let mut events: Vec<Event> = reply
            .as_array()
            .context("Frigate's event list is not a list")?
            .iter()
            .filter_map(to_event)
            .collect();
        events.sort_by(|a, b| b.start.total_cmp(&a.start));
        Ok(events)
    }

    pub async fn list(&self, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        let events = self.events(false).await?;
        let mut out = Vec::new();
        if query.is_none() {
            out.push(Entry {
                id: "digest".into(),
                title: format!("Camera events, last {} days", self.days),
                kind: "page".into(),
                group: Some(format!("{} events with snapshots", events.len())),
                size: Some(events.len() as u64 * 20_000),
                date: None,
                duration_secs: None,
            });
        }
        out.extend(
            events
                .iter()
                .filter(|e| e.has_clip)
                .filter(|e| {
                    crate::matches(
                        query,
                        &[
                            Some(&e.camera),
                            Some(&e.label),
                            e.sub_label.as_deref(),
                            Some(&e.zones.join(" ")),
                        ],
                    )
                })
                .map(|e| Entry {
                    id: e.id.clone(),
                    title: event_title(e),
                    kind: "video".into(),
                    group: Some(pretty(&e.camera)),
                    size: None,
                    date: Some(when(e.start, "%Y-%m-%d")),
                    duration_secs: e.end.map(|end| (end - e.start).max(0.0).round() as u64),
                }),
        );
        out.truncate(limit);
        Ok(out)
    }

    pub fn digest_ids(&self) -> Vec<String> {
        vec!["digest".into()]
    }

    pub async fn fetch(&self, id: &str, dir: &Path) -> Result<Fetched> {
        if id == "digest" {
            return self.digest(dir).await;
        }
        if id.contains('/') || id.contains("..") {
            bail!("{id:?} is not an event ID");
        }
        let event = http::json(self.get(&format!("/api/events/{id}")))
            .await
            .ok()
            .as_ref()
            .and_then(to_event)
            .with_context(|| format!("Frigate has no event {id:?}"))?;
        if !event.has_clip {
            bail!("event {id} has no clip");
        }
        let path = http::download(
            self.get(&format!("/api/events/{id}/clip.mp4")),
            dir,
            &format!("{}.mp4", event_title(&event)),
        )
        .await?;
        let cover = http::cover(
            self.get(&format!("/api/events/{id}/snapshot.jpg")).query(&[
                ("height", "240"),
                ("quality", "70"),
                ("bbox", "1"),
            ]),
            dir,
        )
        .await;
        Ok(Fetched {
            path,
            parts: Vec::new(),
            title: event_title(&event),
            kind: Some("video".into()),
            owned: true,
            meta: ItemMeta {
                collection: Some("cameras".into()),
                series: Some(pretty(&event.camera)),
                name: Some(format!(
                    "{} at {}",
                    what(&event),
                    when(event.start, "%-I:%M %p")
                )),
                date: Some(when(event.start, "%Y-%m-%d")),
                duration_secs: event.end.map(|e| (e - event.start).max(0.0).round() as u64),
                ..ItemMeta::default()
            },
            cover,
        })
    }

    async fn digest(&self, dir: &Path) -> Result<Fetched> {
        let mut events = self.events(true).await?;
        // Thumbnails missing from the list: ask for each (small JPEGs).
        for e in events.iter_mut().filter(|e| e.thumbnail.is_none()) {
            if let Ok(resp) =
                http::send(self.get(&format!("/api/events/{}/thumbnail.jpg", e.id))).await
                && let Ok(bytes) = resp.bytes().await
                && bytes.len() <= MAX_THUMB
            {
                e.thumbnail = Some(data_encoding::BASE64.encode(&bytes));
            }
        }
        let now = jiff::Timestamp::now().as_second() as f64;
        let page = render(&events, self.days, now);
        let path = dir.join("Camera events.html");
        tokio::fs::write(&path, page).await?;
        Ok(Fetched {
            path,
            parts: Vec::new(),
            title: format!("Camera events, last {} days", self.days),
            kind: Some("page".into()),
            owned: true,
            meta: ItemMeta {
                collection: Some("cameras".into()),
                series: Some("Digest".into()),
                name: Some(format!("Camera events, last {} days", self.days)),
                date: Some(when(now, "%Y-%m-%d")),
                latest_only: true,
                ..ItemMeta::default()
            }
            .with_summary(Some(&format!("{} events.", events.len()))),
            cover: None,
        })
    }
}

fn to_event(v: &Value) -> Option<Event> {
    let sub_label = match v.get("sub_label") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        // Frigate 0.14+: [name, score].
        Some(Value::Array(a)) => a.first().and_then(Value::as_str).map(str::to_owned),
        _ => None,
    };
    Some(Event {
        id: http::str_of(v, "id")?,
        camera: http::str_of(v, "camera")?,
        label: http::str_of(v, "label").unwrap_or_else(|| "event".into()),
        sub_label,
        start: v.get("start_time").and_then(Value::as_f64)?,
        end: v.get("end_time").and_then(Value::as_f64),
        zones: v
            .get("zones")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        score: v
            .pointer("/data/top_score")
            .or_else(|| v.get("top_score"))
            .and_then(Value::as_f64),
        has_clip: v.get("has_clip").and_then(Value::as_bool).unwrap_or(false),
        thumbnail: http::str_of(v, "thumbnail").filter(|t| t.len() <= MAX_THUMB * 4 / 3 + 4),
    })
}

/// `front_door` → `Front door`.
fn pretty(camera: &str) -> String {
    let s = camera.replace(['_', '-'], " ");
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => s,
    }
}

/// `Person (Alex)`.
fn what(e: &Event) -> String {
    match &e.sub_label {
        Some(s) => format!("{} ({s})", pretty(&e.label)),
        None => pretty(&e.label),
    }
}

fn event_title(e: &Event) -> String {
    format!(
        "{}: {} {}",
        pretty(&e.camera),
        what(e).to_lowercase(),
        when(e.start, "%a %-d %b %-I:%M %p")
    )
}

/// Unix seconds in the hub's local time zone.
fn when(secs: f64, fmt: &str) -> String {
    jiff::Timestamp::from_second(secs as i64)
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime(fmt)
                .to_string()
        })
        .unwrap_or_default()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render(events: &[Event], days: u32, now: f64) -> String {
    let mut s = String::with_capacity(events.len() * 16_000 + 2_000);
    let _ = write!(
        s,
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Camera events</title><style>
:root{{--bg:#16232a;--card:#203139;--ink:#e4ece8;--dim:#93ac9e;--line:#2c424b;--lamp:#e2a845;color-scheme:dark}}
@media (prefers-color-scheme:light){{:root{{--bg:#eef3f1;--card:#ffffff;--ink:#1b2a30;--dim:#4f6a5f;--line:#c9d6d1;--lamp:#b97812;color-scheme:light}}}}
body{{margin:0;padding:1.25rem;font:15px/1.45 system-ui,sans-serif;background:var(--bg);color:var(--ink)}}
h1{{font:500 1.8rem Georgia,serif;margin:0}}h2{{font:500 1.15rem Georgia,serif;margin:1.75rem 0 .7rem;color:var(--ink)}}
.sub{{color:var(--dim);font-size:.85rem;margin:.3rem 0 0}}
.chips{{display:flex;flex-wrap:wrap;gap:.4rem;margin-top:.9rem}}
.chip{{padding:.2rem .65rem;border:1px solid var(--line);border-radius:1rem;font-size:.8rem;color:var(--dim)}}
.chip b{{color:var(--ink)}}
.grid{{display:grid;grid-template-columns:repeat(auto-fill,minmax(13rem,1fr));gap:.85rem}}
.ev{{background:var(--card);color:var(--ink);border-radius:.6rem;overflow:hidden;box-shadow:0 4px 14px rgb(0 0 0/.18)}}
.ev img{{display:block;width:100%;aspect-ratio:16/10;object-fit:cover;background:#000}}
.ev .noimg{{aspect-ratio:16/10;display:grid;place-items:center;color:var(--dim);font-size:.8rem;background:var(--line)}}
.ev p{{margin:0;padding:.5rem .7rem}}.ev .what{{font-weight:600}}
.ev .time{{float:right;color:var(--lamp);font-weight:600}}
.ev .meta{{color:var(--dim);font-size:.8rem;padding-top:0}}
</style></head><body><h1>Camera events</h1>
<p class="sub">{} events in the last {days} days · made {}</p>"#,
        events.len(),
        when(now, "%a %-d %b %-I:%M %p")
    );
    // At a glance: how many per camera and per kind of thing.
    let mut counts: Vec<(String, usize)> = Vec::new();
    for key in events
        .iter()
        .map(|e| pretty(&e.camera))
        .chain(events.iter().map(|e| match e.label.as_str() {
            "person" => "People".to_owned(),
            other => format!("{}s", pretty(other)),
        }))
    {
        match counts.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => counts.push((key, 1)),
        }
    }
    if !counts.is_empty() {
        s.push_str(r#"<div class="chips">"#);
        for (k, n) in &counts {
            let _ = write!(s, r#"<span class="chip"><b>{n}</b> {}</span>"#, escape(k));
        }
        s.push_str("</div>");
    }
    if events.is_empty() {
        s.push_str("<p>Nothing happened. Quiet days.</p>");
    }
    let mut current_day = String::new();
    for e in events {
        let day = when(e.start, "%A %-d %B");
        if day != current_day {
            if !current_day.is_empty() {
                s.push_str("</div>");
            }
            let _ = write!(s, r#"<h2>{}</h2><div class="grid">"#, escape(&day));
            current_day = day;
        }
        s.push_str(r#"<div class="ev">"#);
        match &e.thumbnail {
            // Base64 alphabet only, so it can't break out of the attribute.
            Some(t)
                if t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) =>
            {
                let _ = write!(s, r#"<img alt="" src="data:image/jpeg;base64,{t}">"#);
            }
            _ => s.push_str(r#"<div class="noimg">no snapshot</div>"#),
        }
        let mut meta = Vec::new();
        if let Some(end) = e.end {
            meta.push(format!("{}s", (end - e.start).max(0.0).round() as u64));
        }
        if !e.zones.is_empty() {
            meta.push(
                e.zones
                    .iter()
                    .map(|z| pretty(z))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        if let Some(score) = e.score {
            meta.push(format!("{:.0}%", score * 100.0));
        }
        let _ = write!(
            s,
            r#"<p class="what"><span class="time">{}</span>{} · {}</p><p class="meta">{}</p></div>"#,
            escape(&when(e.start, "%-I:%M %p")),
            escape(&pretty(&e.camera)),
            escape(&what(e)),
            escape(&meta.join(" · "))
        );
    }
    if !current_day.is_empty() {
        s.push_str("</div>");
    }
    s.push_str("</body></html>\n");
    s
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::extract::{Path as AxPath, Query};
    use axum::routing::get;
    use serde_json::json;

    use super::*;

    fn events_json(now: i64) -> Value {
        json!([
            {"id": "e1", "camera": "front_door", "label": "person", "sub_label": ["Alex", 0.9],
             "start_time": now - 3600, "end_time": now - 3580, "zones": ["porch"],
             "data": {"top_score": 0.87}, "has_clip": true, "thumbnail": "QUJD"},
            {"id": "e2", "camera": "driveway", "label": "car", "sub_label": null,
             "start_time": now - 90000, "end_time": null, "zones": [],
             "has_clip": false, "thumbnail": "<script>"}
        ])
    }

    #[tokio::test]
    async fn digest_and_clips() {
        let now = jiff::Timestamp::now().as_second();
        let app = Router::new()
            .route(
                "/api/events",
                get(move |Query(q): Query<Vec<(String, String)>>| async move {
                    assert!(
                        q.iter()
                            .any(|(k, v)| k == "cameras" && v == "front_door,driveway")
                    );
                    assert!(q.iter().any(|(k, _)| k == "after"));
                    axum::Json(events_json(now))
                }),
            )
            .route(
                "/api/events/{id}",
                get(move |AxPath(id): AxPath<String>| async move {
                    let all = events_json(now);
                    let e = all
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|e| e["id"] == id.as_str())
                        .cloned();
                    axum::Json(e.unwrap_or(Value::Null))
                }),
            )
            .route("/api/events/{id}/clip.mp4", get(|| async { "clip bytes" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let m = Frigate::new(&FrigateModule {
            name: "cams".into(),
            url: format!("http://{addr}"),
            token: None,
            days: 2,
            cameras: vec!["front_door".into(), "driveway".into()],
            labels: vec![],
            max_events: 50,
            refresh: seepd_core::HumanDuration(std::time::Duration::from_secs(3600)),
            profile: None,
        })
        .unwrap();

        let list = m.list(None, 10).await.unwrap();
        assert_eq!(list[0].id, "digest");
        assert_eq!(list.len(), 2, "digest plus the one event with a clip");
        assert_eq!(list[1].id, "e1");
        assert!(
            list[1].title.starts_with("Front door: person (alex)"),
            "{}",
            list[1].title
        );
        assert_eq!(list[1].duration_secs, Some(20));
        assert_eq!(m.list(Some("porch"), 10).await.unwrap().len(), 1);

        let dir = tempfile::tempdir().unwrap();
        let digest = m.fetch("digest", dir.path()).await.unwrap();
        let page = std::fs::read_to_string(&digest.path).unwrap();
        assert!(page.contains("data:image/jpeg;base64,QUJD"));
        assert!(
            !page.contains("<script"),
            "a bad thumbnail is dropped, not embedded"
        );
        assert!(page.contains("Person (Alex)"));
        assert!(page.contains("Porch"));
        assert!(page.contains("87%"));
        assert!(digest.meta.latest_only);
        assert_eq!(digest.meta.collection.as_deref(), Some("cameras"));

        let clip = m.fetch("e1", dir.path()).await.unwrap();
        assert_eq!(std::fs::read(&clip.path).unwrap(), b"clip bytes");
        assert_eq!(clip.meta.series.as_deref(), Some("Front door"));
        assert!(m.fetch("e2", dir.path()).await.is_err(), "no clip");
        assert!(m.fetch("../x", dir.path()).await.is_err());
    }
}
