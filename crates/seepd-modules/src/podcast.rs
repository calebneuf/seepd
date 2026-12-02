//! `podcast`: episodes from RSS 2.0 or Atom feeds.
//!
//! Browse queries:
//! - none, or text: newest episodes across all feeds, filtered by text
//! - `feeds`: one folder entry per configured feed
//! - `feed:<n>`: episodes of the n-th feed
//! - a feed URL: episodes of that feed, even if not configured

use std::path::Path;

use anyhow::{Context, Result, bail};
use reqwest::Client;
use seepd_core::ItemMeta;
use seepd_core::api::Entry;
use seepd_core::module::PodcastModule;

use crate::{Fetched, http};

#[derive(Debug)]
pub struct Podcast {
    http: Client,
    feeds: Vec<String>,
}

/// One episode with its enclosure.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Episode {
    entry: Entry,
    url: String,
    sort_key: i64,
}

impl Podcast {
    pub fn new(cfg: &PodcastModule) -> Result<Self> {
        Ok(Self {
            http: http::client()?,
            feeds: cfg.feeds.clone(),
        })
    }

    pub async fn list(&self, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        match query {
            Some("feeds") => {
                let mut out = Vec::new();
                for (i, url) in self.feeds.iter().enumerate() {
                    let title = match self.load(url).await {
                        Ok((title, _)) => title,
                        Err(e) => format!("{url} (unreachable: {e:#})"),
                    };
                    out.push(Entry {
                        id: format!("feed:{i}"),
                        title,
                        kind: "folder".into(),
                        group: None,
                        size: None,
                        date: None,
                        duration_secs: None,
                    });
                }
                Ok(out)
            }
            Some(q) if q.starts_with("feed:") => {
                let url = self.feed_by_index(q)?;
                Ok(self
                    .load(url)
                    .await?
                    .1
                    .into_iter()
                    .map(|e| e.entry)
                    .collect())
            }
            Some(q) if is_url(q) => {
                Ok(self.load(q).await?.1.into_iter().map(|e| e.entry).collect())
            }
            _ => {
                let mut all = self.all_episodes().await?;
                all.retain(|e| {
                    crate::matches(query, &[Some(&e.entry.title), e.entry.group.as_deref()])
                });
                all.truncate(limit);
                Ok(all.into_iter().map(|e| e.entry).collect())
            }
        }
    }

    pub async fn fetch(&self, id: &str, dir: &Path) -> Result<Fetched> {
        let (url, title, meta) = if is_url(id) {
            (id.to_owned(), None, ItemMeta::default())
        } else {
            let ep = self
                .all_episodes()
                .await?
                .into_iter()
                .find(|e| e.entry.id == id)
                .with_context(|| format!("no episode {id:?} in the configured feeds"))?;
            let meta = ItemMeta {
                collection: Some("podcasts".into()),
                series: ep.entry.group.clone(),
                name: Some(ep.entry.title.clone()),
                date: ep.entry.date.as_deref().and_then(iso_date),
                duration_secs: ep.entry.duration_secs,
                ..ItemMeta::default()
            };
            (ep.url, Some(ep.entry.title), meta)
        };
        let fallback = title.clone().unwrap_or_else(|| "episode".into());
        let path = http::download(self.http.get(&url), dir, &fallback).await?;
        let title = title.unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        let mut meta = meta;
        if meta.collection.is_none() {
            meta.collection = Some("podcasts".into());
        }
        Ok(Fetched {
            parts: Vec::new(),
            path,
            title,
            kind: Some("audio".into()),
            owned: true,
            meta,
            cover: None,
        })
    }

    fn feed_by_index(&self, q: &str) -> Result<&String> {
        let n: usize = q["feed:".len()..]
            .parse()
            .context("expected feed:<number>")?;
        self.feeds
            .get(n)
            .with_context(|| format!("there is no feed {n} (see `browse <module> feeds`)"))
    }

    /// Every configured feed's episodes, newest first. A broken feed is
    /// logged and skipped so one dead URL doesn't hide the rest.
    async fn all_episodes(&self) -> Result<Vec<Episode>> {
        if self.feeds.is_empty() {
            bail!("no feeds configured; add `feeds = [...]` to this module");
        }
        let mut all = Vec::new();
        for url in &self.feeds {
            match self.load(url).await {
                Ok((_, eps)) => all.extend(eps),
                Err(e) => tracing::warn!(feed = %url, "skipping feed: {e:#}"),
            }
        }
        all.sort_by_key(|e| std::cmp::Reverse(e.sort_key));
        Ok(all)
    }

    async fn load(&self, url: &str) -> Result<(String, Vec<Episode>)> {
        let text = http::text(self.http.get(url)).await?;
        parse_feed(&text).with_context(|| format!("reading feed {url}"))
    }
}

/// `itunes:duration`: seconds, `MM:SS`, or `HH:MM:SS`.
fn parse_duration(text: &str) -> Option<u64> {
    let mut total: u64 = 0;
    for part in text.trim().split(':') {
        let n: f64 = part.trim().parse().ok()?;
        total = total * 60 + n.max(0.0) as u64;
    }
    (total > 0).then_some(total)
}

/// A feed date (RFC 2822 or RFC 3339) as `YYYY-MM-DD`.
fn iso_date(text: &str) -> Option<String> {
    let secs = parse_date(text)?;
    let ts = jiff::Timestamp::from_second(secs).ok()?;
    Some(ts.strftime("%Y-%m-%d").to_string())
}

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

/// Parses RSS 2.0 or Atom. Returns the feed title and its episodes that
/// have an enclosure.
fn parse_feed(text: &str) -> Result<(String, Vec<Episode>)> {
    let doc = roxmltree::Document::parse(text).context("not valid XML")?;
    let root = doc.root_element();
    let child_text = |node: roxmltree::Node<'_, '_>, name: &str| {
        node.children()
            .find(|c| c.is_element() && c.tag_name().name() == name)
            .and_then(|c| c.text())
            .map(|t| t.trim().to_owned())
    };
    let (feed_node, item_tag) = match root.tag_name().name() {
        "rss" => (
            root.children()
                .find(|c| c.tag_name().name() == "channel")
                .context("RSS without <channel>")?,
            "item",
        ),
        "feed" => (root, "entry"),
        other => bail!("not an RSS or Atom feed (root is <{other}>)"),
    };
    let feed_title = child_text(feed_node, "title").unwrap_or_else(|| "Podcast".into());

    let mut episodes = Vec::new();
    for (pos, item) in feed_node
        .children()
        .filter(|c| c.is_element() && c.tag_name().name() == item_tag)
        .enumerate()
    {
        let enclosure = item.children().find(|c| {
            c.tag_name().name() == "enclosure"
                || (c.tag_name().name() == "link" && c.attribute("rel") == Some("enclosure"))
        });
        let Some(enclosure) = enclosure else { continue };
        let Some(url) = enclosure.attribute("url").or(enclosure.attribute("href")) else {
            continue;
        };
        let title = child_text(item, "title").unwrap_or_else(|| "Untitled".into());
        let guid = child_text(item, "guid")
            .or_else(|| child_text(item, "id"))
            .unwrap_or_else(|| url.to_owned());
        let date = child_text(item, "pubDate")
            .or_else(|| child_text(item, "published"))
            .or_else(|| child_text(item, "updated"));
        // Undated items keep feed order (feeds list newest first).
        let sort_key = date
            .as_deref()
            .and_then(parse_date)
            .unwrap_or(-i64::try_from(pos).unwrap_or(0));
        episodes.push(Episode {
            entry: Entry {
                id: http::short_id(&guid),
                title,
                kind: "audio".into(),
                group: Some(feed_title.clone()),
                size: enclosure
                    .attribute("length")
                    .and_then(|l| l.parse().ok())
                    .filter(|&n: &u64| n > 0),
                date,
                duration_secs: child_text(item, "duration")
                    .as_deref()
                    .and_then(parse_duration),
            },
            url: url.to_owned(),
            sort_key,
        });
    }
    Ok((feed_title, episodes))
}

/// RFC 2822 (RSS) or RFC 3339 (Atom) → Unix seconds.
fn parse_date(s: &str) -> Option<i64> {
    jiff::fmt::rfc2822::parse(s)
        .map(|z| z.timestamp())
        .or_else(|_| s.parse::<jiff::Timestamp>())
        .ok()
        .map(jiff::Timestamp::as_second)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RSS: &str = r#"<?xml version="1.0"?>
<rss version="2.0"><channel><title>Van Talk</title>
  <item><title>Older</title><guid>ep-1</guid><pubDate>Mon, 02 Nov 2026 10:00:00 +0000</pubDate>
    <enclosure url="http://h/ep1.mp3" length="1234" type="audio/mpeg"/></item>
  <item><title>No audio</title><guid>ep-x</guid></item>
  <item><title>Newer</title><guid>ep-2</guid><pubDate>Tue, 03 Nov 2026 10:00:00 +0000</pubDate>
    <enclosure url="http://h/ep2.mp3" length="0" type="audio/mpeg"/></item>
</channel></rss>"#;

    const ATOM: &str = r#"<?xml version="1.0"?>
<feed xmlns="http://www.w3.org/2005/Atom"><title>Atom Cast</title>
  <entry><title>One</title><id>urn:1</id><updated>2026-11-01T00:00:00Z</updated>
    <link rel="enclosure" href="http://h/one.opus" length="99"/></entry>
</feed>"#;

    #[test]
    fn parses_rss_and_atom() {
        let (title, eps) = parse_feed(RSS).unwrap();
        assert_eq!(title, "Van Talk");
        assert_eq!(eps.len(), 2, "items without enclosures are skipped");
        assert_eq!(eps[0].entry.size, Some(1234));
        assert_eq!(eps[1].entry.size, None, "length 0 means unknown");
        assert!(eps[1].sort_key > eps[0].sort_key);
        assert_eq!(eps[0].entry.id, http::short_id("ep-1"));

        let (title, eps) = parse_feed(ATOM).unwrap();
        assert_eq!(title, "Atom Cast");
        assert_eq!(eps[0].url, "http://h/one.opus");
        assert_eq!(eps[0].entry.group.as_deref(), Some("Atom Cast"));

        assert!(parse_feed("<html/>").is_err());
    }
}
