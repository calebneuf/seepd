//! Turning the library into shelves, series, and cards.
//!
//! Pure functions over [`LibEntry`] lists, so the grouping and wording can
//! be tested without a server or database.

use std::collections::BTreeMap;

use seepd_core::ByteSize;
use seepd_core::api::{Entry, ProfileInfo};
use seepd_edge::LibEntry;

/// One shelf in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShelfDef {
    /// URL key.
    pub key: &'static str,
    /// Sidebar label.
    pub label: &'static str,
    /// Items are grouped into series (shows, channels, feeds, albums).
    pub grouped: bool,
    /// Cover shape: `poster` (2:3), `wide` (16:9), or `square`.
    pub shape: &'static str,
    /// SVG path for the sidebar icon (24×24, stroked).
    pub icon: &'static str,
}

/// Every shelf, in sidebar order. Only non-empty ones are shown.
pub const SHELVES: &[ShelfDef] = &[
    ShelfDef {
        key: "movies",
        label: "Movies",
        grouped: false,
        shape: "poster",
        icon: "M4 4h16v16H4zM8 4v16M16 4v16M4 9h4M4 15h4M16 9h4M16 15h4",
    },
    ShelfDef {
        key: "tv",
        label: "TV shows",
        grouped: true,
        shape: "poster",
        icon: "M3 7h18v12H3zM8 3l4 4 4-4",
    },
    ShelfDef {
        key: "socials",
        label: "Socials",
        grouped: true,
        shape: "wide",
        icon: "M3 6h18v12H3zM10 9l5 3-5 3z",
    },
    ShelfDef {
        key: "videos",
        label: "Videos",
        grouped: false,
        shape: "wide",
        icon: "M3 6h13v12H3zM16 10l5-3v10l-5-3",
    },
    ShelfDef {
        key: "books",
        label: "Audiobooks",
        grouped: true,
        shape: "square",
        icon: "M4 15v-3a8 8 0 0 1 16 0v3M4 15h3v5H4zM17 15h3v5h-3z",
    },
    ShelfDef {
        key: "podcasts",
        label: "Podcasts",
        grouped: true,
        shape: "square",
        icon: "M12 3a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3zM5 11a7 7 0 0 0 14 0M12 18v3",
    },
    ShelfDef {
        key: "music",
        label: "Music",
        grouped: true,
        shape: "square",
        icon: "M9 18V5l11-2v13M9 18a3 3 0 1 1-6 0 3 3 0 0 1 6 0zM20 16a3 3 0 1 1-6 0 3 3 0 0 1 6 0z",
    },
    ShelfDef {
        key: "audio",
        label: "Audio",
        grouped: false,
        shape: "square",
        icon: "M4 10v4M8 7v10M12 4v16M16 8v8M20 11v2",
    },
    ShelfDef {
        key: "forecasts",
        label: "Weather",
        grouped: false,
        shape: "wide",
        icon: "M7 18h10a4 4 0 0 0 0-8 6 6 0 0 0-11.6 1.6A3.3 3.3 0 0 0 7 18z",
    },
    ShelfDef {
        key: "cameras",
        label: "Cameras",
        grouped: true,
        shape: "wide",
        icon: "M3 8h4l2-3h6l2 3h4v11H3zM12 17a4 4 0 1 0 0-8 4 4 0 0 0 0 8z",
    },
    ShelfDef {
        key: "maps",
        label: "Maps",
        grouped: false,
        shape: "wide",
        icon: "M3 6l6-2 6 2 6-2v14l-6 2-6-2-6 2zM9 4v14M15 6v14",
    },
    ShelfDef {
        key: "files",
        label: "Files",
        grouped: false,
        shape: "square",
        icon: "M6 3h8l4 4v14H6zM14 3v4h4",
    },
];

/// The shelf definition for `key`.
#[must_use]
pub fn shelf_def(key: &str) -> Option<&'static ShelfDef> {
    SHELVES.iter().find(|s| s.key == key)
}

/// Which shelf an item sits on.
#[must_use]
pub fn shelf_of(e: &LibEntry) -> &'static str {
    if let Some(c) = e.meta.collection.as_deref()
        && let Some(def) = shelf_def(c)
    {
        return def.key;
    }
    match e.kind.as_str() {
        "video" => "videos",
        "audio" => "audio",
        _ => "files",
    }
}

/// The series an item belongs to on a grouped shelf.
#[must_use]
pub fn series_of(e: &LibEntry) -> String {
    e.meta
        .series
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Other".to_owned())
}

/// A tile with a cover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// Where it leads; empty for items still arriving.
    pub href: String,
    /// Big line.
    pub title: String,
    /// Small line under it.
    pub subtitle: String,
    /// Cover image URL, if any.
    pub cover: Option<String>,
    /// Shown on the placeholder when there's no cover.
    pub initials: String,
    /// Placeholder colour, 0–359.
    pub hue: u16,
    /// Watched progress to draw under the cover.
    pub percent: Option<u8>,
    /// Corner badge: `New`, `3 new`, `Arriving 40%`.
    pub badge: Option<String>,
    /// `poster`, `wide`, or `square`.
    pub shape: &'static str,
    /// Still on its way: shown dimmed.
    pub arriving: bool,
}

/// Percent-encodes a URL path segment or query value.
#[must_use]
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// URL of one of an item's library files.
#[must_use]
pub fn file_url(id: i64, name: &str) -> String {
    format!("/files/{id}/{}", encode(name))
}

/// URL of a series page.
#[must_use]
pub fn series_url(shelf: &str, series: &str) -> String {
    format!("/shelf/{shelf}?series={}", encode(series))
}

fn initials(text: &str) -> String {
    text.split_whitespace()
        .filter_map(|w| w.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

fn hue(text: &str) -> u16 {
    let h = text.bytes().fold(2166136261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16777619)
    });
    u16::try_from(h % 360).unwrap_or(0)
}

fn cover_url(e: &LibEntry) -> Option<String> {
    e.cover.as_deref().map(|c| file_url(e.id, c))
}

/// `1h 42m`, `42 min`, `50 s`.
#[must_use]
pub fn human_duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

/// `S01E03`, `E03`, or empty.
#[must_use]
pub fn episode_code(e: &LibEntry) -> String {
    if shelf_of(e) == "books" {
        return e
            .meta
            .episode
            .map(|n| format!("Book {n}"))
            .unwrap_or_default();
    }
    match (e.meta.season, e.meta.episode) {
        (Some(s), Some(n)) => format!("S{s:02}E{n:02}"),
        (None, Some(n)) => format!("E{n:02}"),
        _ => String::new(),
    }
}

/// The item's own name, without the series prefix the hub's title carries.
#[must_use]
pub fn short_name(e: &LibEntry) -> String {
    e.meta
        .name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| e.title.clone())
}

fn arriving_badge(e: &LibEntry) -> Option<String> {
    match e.state.as_str() {
        "seeping" => Some(format!(
            "Arriving {}%",
            e.have.saturating_mul(100).checked_div(e.size).unwrap_or(0)
        )),
        "pending" => Some("Waiting".to_owned()),
        _ => None,
    }
}

/// How long ago something new counts as "New".
const NEW_FOR_SECS: i64 = 3 * 24 * 3600;

fn is_new(e: &LibEntry, now: i64) -> bool {
    e.is_complete() && e.playback.is_none() && now - e.created_at < NEW_FOR_SECS
}

/// A card for one item.
#[must_use]
pub fn item_card(e: &LibEntry, now: i64, with_series: bool) -> Card {
    let shelf = shelf_def(shelf_of(e)).unwrap_or(&SHELVES[SHELVES.len() - 1]);
    let code = episode_code(e);
    let (title, subtitle) = if with_series && e.meta.series.is_some() {
        let mut sub = code.clone();
        if !sub.is_empty() {
            sub.push_str(" · ");
        }
        sub.push_str(&short_name(e));
        (series_of(e), sub)
    } else {
        let mut sub = Vec::new();
        if !code.is_empty() {
            sub.push(code);
        }
        if let Some(y) = e.meta.year {
            sub.push(y.to_string());
        }
        if let Some(d) = e.meta.duration_secs {
            sub.push(human_duration(d));
        } else if let Some(date) = e.meta.date.as_ref().filter(|_| sub.is_empty()) {
            sub.push(format!("Updated {date}"));
        } else if sub.is_empty() {
            sub.push(ByteSize(e.size).human());
        }
        (short_name(e), sub.join(" · "))
    };
    let badge = arriving_badge(e).or_else(|| is_new(e, now).then(|| "New".to_owned()));
    Card {
        href: if e.is_complete() {
            format!("/items/{}", e.id)
        } else {
            String::new()
        },
        initials: initials(&title),
        hue: hue(&title),
        title,
        subtitle,
        cover: cover_url(e),
        percent: e
            .playback
            .as_ref()
            .and_then(|p| p.percent())
            .filter(|p| *p > 0),
        badge,
        shape: shelf.shape,
        arriving: !e.is_complete(),
    }
}

/// Canonical order inside a series: season, episode, date, arrival.
fn episode_order(a: &&LibEntry, b: &&LibEntry) -> std::cmp::Ordering {
    let key = |e: &LibEntry| {
        (
            e.meta.season.unwrap_or(0),
            e.meta.episode.unwrap_or(u32::MAX),
            e.meta.date.clone().unwrap_or_default(),
            e.created_at,
            e.id,
        )
    };
    key(a).cmp(&key(b))
}

/// Items on `shelf`, grouped by series when the shelf is grouped.
fn by_series<'a>(entries: &'a [LibEntry], shelf: &str) -> BTreeMap<String, Vec<&'a LibEntry>> {
    let mut groups: BTreeMap<String, Vec<&LibEntry>> = BTreeMap::new();
    for e in entries.iter().filter(|e| shelf_of(e) == shelf) {
        groups.entry(series_of(e)).or_default().push(e);
    }
    for list in groups.values_mut() {
        list.sort_by(episode_order);
    }
    groups
}

/// One place on the weather shelf: its latest forecast, with older ones
/// behind a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// Place name.
    pub name: String,
    /// Edge item ID of the newest forecast that has arrived; `None` while
    /// the first one is still on its way.
    pub latest: Option<i64>,
    /// `Updated 2026-12-02`, or arrival progress.
    pub updated: String,
    /// The newest forecast at a glance (`-3° Clear · today -10° to 4°`),
    /// from hubs that send one.
    pub summary: Option<String>,
    /// Earlier forecasts kept for this place.
    pub older: usize,
    /// The list of all forecasts for this place.
    pub all_href: String,
}

/// Places on the weather shelf, by name, each with its newest forecast.
#[must_use]
pub fn forecast_places(entries: &[LibEntry]) -> Vec<Place> {
    by_series(entries, "forecasts")
        .into_iter()
        .map(|(name, list)| {
            let newest = list
                .iter()
                .filter(|e| e.is_complete())
                .max_by_key(|e| (e.created_at, e.id));
            let here = list.iter().filter(|e| e.is_complete()).count();
            let updated = match newest {
                Some(e) => match &e.meta.date {
                    Some(d) => format!("Updated {d}"),
                    None => "Latest forecast".to_owned(),
                },
                None => list
                    .iter()
                    .find_map(|e| arriving_badge(e))
                    .unwrap_or_else(|| "Arriving".to_owned()),
            };
            Place {
                all_href: series_url("forecasts", &name),
                latest: newest.map(|e| e.id),
                summary: newest.and_then(|e| e.meta.summary.clone()),
                updated,
                older: here.saturating_sub(1),
                name,
            }
        })
        .collect()
}

/// Days since 1970-01-01 for a civil date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The day number of a `YYYY-MM-DD…` date.
fn day_of(date: &str) -> Option<i64> {
    let mut parts = date.get(..10)?.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| days_from_civil(y, m, d))
}

/// `Today`, `3 days ago`, `2 weeks ago`, `5 months ago`.
fn ago(days: i64) -> String {
    let unit = |n: i64, one: &str| {
        if n == 1 {
            format!("1 {one} ago")
        } else {
            format!("{n} {one}s ago")
        }
    };
    match days {
        ..=0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        2..7 => unit(days, "day"),
        7..30 => unit(days / 7, "week"),
        30..365 => unit(days / 30, "month"),
        _ => unit(days / 365, "year"),
    }
}

/// Every item on `shelf` as its own card, newest posted first, with the
/// channel and when it was posted under the title: a subscription feed.
#[must_use]
pub fn feed_cards(entries: &[LibEntry], shelf: &ShelfDef, now: i64) -> Vec<Card> {
    let today = now.div_euclid(86_400);
    let posted = |e: &LibEntry| {
        e.meta
            .date
            .as_deref()
            .and_then(day_of)
            .unwrap_or_else(|| e.created_at.div_euclid(86_400))
    };
    let mut list: Vec<&LibEntry> = entries
        .iter()
        .filter(|e| shelf_of(e) == shelf.key)
        .collect();
    list.sort_by_key(|e| std::cmp::Reverse((posted(e), e.created_at, e.id)));
    list.into_iter()
        .map(|e| {
            let mut card = item_card(e, now, false);
            let mut sub = Vec::new();
            if let Some(series) = e.meta.series.as_deref().filter(|s| !s.trim().is_empty()) {
                sub.push(series.to_owned());
            }
            sub.push(ago(today - posted(e)));
            if let Some(d) = e.meta.duration_secs {
                sub.push(human_duration(d));
            }
            card.subtitle = sub.join(" · ");
            card
        })
        .collect()
}

/// Cards for a shelf page: one per series on grouped shelves, else one per
/// item. Most recently added first.
#[must_use]
pub fn shelf_cards(entries: &[LibEntry], shelf: &ShelfDef, now: i64) -> Vec<Card> {
    if !shelf.grouped {
        return entries
            .iter()
            .filter(|e| shelf_of(e) == shelf.key)
            .map(|e| item_card(e, now, false))
            .collect();
    }
    let mut cards: Vec<(i64, Card)> = by_series(entries, shelf.key)
        .into_iter()
        .map(|(name, list)| {
            let here = list.iter().filter(|e| e.is_complete()).count();
            let arriving = list.len() - here;
            let unwatched = list
                .iter()
                .filter(|e| e.is_complete() && !e.playback.as_ref().is_some_and(|p| p.finished))
                .count();
            let fresh = list.iter().filter(|e| is_new(e, now)).count();
            let newest = list.iter().map(|e| e.created_at).max().unwrap_or(0);
            let cover = list
                .iter()
                .rev()
                .find_map(|e| cover_url(e))
                .or_else(|| list.iter().find_map(|e| cover_url(e)));
            let noun = match shelf.key {
                "music" => ("track", "tracks"),
                "books" => ("book", "books"),
                "socials" => ("video", "videos"),
                _ => ("episode", "episodes"),
            };
            let mut subtitle = format!("{here} {}", if here == 1 { noun.0 } else { noun.1 });
            if unwatched > 0 && unwatched < here {
                subtitle.push_str(&format!(" · {unwatched} unwatched"));
            }
            let badge = if arriving > 0 {
                Some(format!("{arriving} arriving"))
            } else if fresh > 0 {
                Some(format!("{fresh} new"))
            } else {
                None
            };
            let card = Card {
                href: series_url(shelf.key, &name),
                initials: initials(&name),
                hue: hue(&name),
                title: name,
                subtitle,
                cover,
                percent: None,
                badge,
                shape: shelf.shape,
                arriving: here == 0,
            };
            (newest, card)
        })
        .collect();
    cards.sort_by_key(|(newest, _)| std::cmp::Reverse(*newest));
    cards.into_iter().map(|(_, c)| c).collect()
}

/// One row on a series page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeRow {
    /// Edge item ID.
    pub id: i64,
    /// Player link; empty until it arrives.
    pub href: String,
    /// `E03`, or a date for channels and feeds.
    pub code: String,
    /// Name.
    pub name: String,
    /// Running time, date, or arrival progress.
    pub meta: String,
    /// Watched share, when started.
    pub percent: Option<u8>,
    /// Watched to the end.
    pub watched: bool,
    /// Here and playable.
    pub playable: bool,
}

/// A group of rows (a season).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeasonView {
    /// `Season 1`, `Specials`, or empty when there is only one group.
    pub label: String,
    /// Rows in order.
    pub rows: Vec<EpisodeRow>,
}

/// The big play button on a series page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextUp {
    /// Player link.
    pub href: String,
    /// `Resume S01E02 · Pilot`.
    pub label: String,
}

/// A series page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesView {
    /// Series name.
    pub name: String,
    /// Cover URL.
    pub cover: Option<String>,
    /// Placeholder initials.
    pub initials: String,
    /// Placeholder hue.
    pub hue: u16,
    /// Cover shape.
    pub shape: &'static str,
    /// `8 episodes · 3 unwatched`.
    pub summary: String,
    /// The episode to press play on: the one in progress, else the first
    /// unwatched one that has arrived.
    pub next_up: Option<NextUp>,
    /// Season groups.
    pub seasons: Vec<SeasonView>,
    /// Rows are labelled by date (channels, feeds) rather than number.
    pub dated: bool,
}

/// Builds a series page, or `None` if nothing on `shelf` is in `name`.
#[must_use]
pub fn series_view(entries: &[LibEntry], shelf: &ShelfDef, name: &str) -> Option<SeriesView> {
    let groups = by_series(entries, shelf.key);
    let list = groups.get(name)?;
    // Channels and feeds read newest first; shows and albums in order.
    let newest_first = matches!(shelf.key, "socials" | "podcasts" | "cameras" | "forecasts");
    let row = |e: &LibEntry| {
        let watched = e.playback.as_ref().is_some_and(|p| p.finished);
        let meta = match arriving_badge(e) {
            Some(b) => b,
            None => {
                let mut parts = Vec::new();
                if newest_first {
                    // The date is the code column.
                } else if let Some(d) = &e.meta.date {
                    parts.push(d.clone());
                }
                if let Some(d) = e.meta.duration_secs {
                    parts.push(human_duration(d));
                }
                parts.join(" · ")
            }
        };
        EpisodeRow {
            id: e.id,
            href: if e.is_complete() {
                format!("/items/{}", e.id)
            } else {
                String::new()
            },
            code: if newest_first {
                e.meta.date.clone().unwrap_or_default()
            } else {
                e.meta.episode.map(|n| format!("{n}")).unwrap_or_default()
            },
            name: short_name(e),
            meta,
            percent: e
                .playback
                .as_ref()
                .and_then(|p| p.percent())
                .filter(|p| *p > 0 && !watched),
            watched,
            playable: e.is_complete(),
        }
    };

    let mut seasons: Vec<SeasonView> = Vec::new();
    if newest_first {
        seasons.push(SeasonView {
            label: String::new(),
            rows: list.iter().rev().map(|e| row(e)).collect(),
        });
    } else {
        let mut by_season: BTreeMap<u32, Vec<EpisodeRow>> = BTreeMap::new();
        for e in list {
            by_season
                .entry(e.meta.season.unwrap_or(0))
                .or_default()
                .push(row(e));
        }
        let single = by_season.len() == 1;
        for (season, rows) in by_season {
            let label = match (single, season, shelf.key) {
                (true, _, _) => String::new(),
                (_, 0, "tv") => "Specials".to_owned(),
                (_, 0, _) => "Other".to_owned(),
                (_, n, "music") => format!("Disc {n}"),
                (_, n, _) => format!("Season {n}"),
            };
            seasons.push(SeasonView { label, rows });
        }
    }

    let here: Vec<&&LibEntry> = list.iter().filter(|e| e.is_complete()).collect();
    let unwatched = here
        .iter()
        .filter(|e| !e.playback.as_ref().is_some_and(|p| p.finished))
        .count();
    let arriving = list.len() - here.len();
    let mut summary = format!("{} here", here.len());
    if unwatched > 0 && unwatched < here.len() {
        summary.push_str(&format!(" · {unwatched} unwatched"));
    }
    if arriving > 0 {
        summary.push_str(&format!(" · {arriving} on the way"));
    }
    let in_progress = here
        .iter()
        .filter(|e| e.playback.as_ref().is_some_and(|p| p.resume_at().is_some()))
        .max_by_key(|e| e.playback.as_ref().map_or(0, |p| p.updated_at));
    let first_unwatched = if newest_first {
        // For channels, the newest thing not yet seen.
        here.iter().rev().find(|e| e.playback.is_none())
    } else {
        here.iter()
            .find(|e| !e.playback.as_ref().is_some_and(|p| p.finished))
    };
    let next_up = in_progress.or(first_unwatched).map(|e| {
        let label = if e.playback.as_ref().is_some_and(|p| p.resume_at().is_some()) {
            "Resume"
        } else {
            "Play"
        };
        let code = episode_code(e);
        let what = if code.is_empty() {
            short_name(e)
        } else {
            format!("{code} · {}", short_name(e))
        };
        NextUp {
            href: format!("/items/{}", e.id),
            label: format!("{label} {what}"),
        }
    });
    let cover = list.iter().rev().find_map(|e| cover_url(e));
    Some(SeriesView {
        initials: initials(name),
        hue: hue(name),
        name: name.to_owned(),
        cover,
        shape: shelf.shape,
        summary,
        next_up,
        seasons,
        dated: newest_first,
    })
}

/// The item after `id` in its series, if it has arrived.
#[must_use]
pub fn next_in_series(entries: &[LibEntry], id: i64) -> Option<&LibEntry> {
    let me = entries.iter().find(|e| e.id == id)?;
    let shelf = shelf_def(shelf_of(me))?;
    if !shelf.grouped || me.meta.series.is_none() {
        return None;
    }
    let groups = by_series(entries, shelf.key);
    let list = groups.get(&series_of(me))?;
    let pos = list.iter().position(|e| e.id == id)?;
    list[pos + 1..].iter().copied().find(|e| e.is_complete())
}

/// "Continue watching": started and not finished, then the next episode of
/// shows you finished one of recently. Most recent first.
#[must_use]
pub fn continue_watching(entries: &[LibEntry], now: i64) -> Vec<Card> {
    let mut picks: Vec<(i64, &LibEntry)> = entries
        .iter()
        .filter(|e| e.is_complete())
        .filter_map(|e| {
            let p = e.playback.as_ref()?;
            p.resume_at().map(|_| (p.updated_at, e))
        })
        .collect();
    // Up next: for each series, after the most recently finished episode.
    let mut latest: BTreeMap<(String, String), &LibEntry> = BTreeMap::new();
    for e in entries.iter().filter(|e| e.meta.series.is_some()) {
        let Some(p) = e.playback.as_ref().filter(|p| p.finished) else {
            continue;
        };
        let key = (shelf_of(e).to_owned(), series_of(e));
        let newer = latest
            .get(&key)
            .is_none_or(|old| old.playback.as_ref().map_or(0, |q| q.updated_at) < p.updated_at);
        if newer {
            latest.insert(key, e);
        }
    }
    for done in latest.values() {
        let Some(next) = next_in_series(entries, done.id) else {
            continue;
        };
        // Already in progress (listed above) or watched: not "up next".
        let started = next
            .playback
            .as_ref()
            .is_some_and(|p| p.finished || p.resume_at().is_some());
        if started || picks.iter().any(|(_, e)| e.id == next.id) {
            continue;
        }
        let when = done.playback.as_ref().map_or(0, |p| p.updated_at);
        // Only offer the next one for a few weeks.
        if now - when < 30 * 24 * 3600 {
            picks.push((when, next));
        }
    }
    picks.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
    picks
        .into_iter()
        .take(12)
        .map(|(_, e)| {
            let mut card = item_card(e, now, true);
            card.badge = None;
            if e.playback.as_ref().is_none_or(|p| p.resume_at().is_none()) {
                card.badge = Some("Up next".to_owned());
            }
            card
        })
        .collect()
}

/// The newest arrivals, as cards.
#[must_use]
pub fn recently_added(entries: &[LibEntry], now: i64, limit: usize) -> Vec<Card> {
    // Forecasts replace each other every few hours: not news.
    let mut done: Vec<&LibEntry> = entries
        .iter()
        .filter(|e| e.is_complete() && shelf_of(e) != "forecasts")
        .collect();
    done.sort_by_key(|e| std::cmp::Reverse((e.created_at, e.id)));
    done.into_iter()
        .take(limit)
        .map(|e| item_card(e, now, true))
        .collect()
}

// ---- picking from the hub ---------------------------------------------------

/// Estimated bytes to seep `entry` with `profile` (`None`: the original).
#[must_use]
pub fn estimate(entry: &Entry, profile: Option<&ProfileInfo>) -> Option<u64> {
    match profile {
        None => entry.size,
        Some(p) => {
            let kbps = u64::from(p.kbps?);
            let secs = entry.duration_secs?;
            let bytes = secs.saturating_mul(kbps).saturating_mul(1000) / 8;
            // A transcode never makes it bigger than the original.
            Some(entry.size.map_or(bytes, |s| bytes.min(s)))
        }
    }
}

/// "about 3h at today's rate", from bytes and bits per second.
#[must_use]
pub fn eta_words(bytes: u64, bps: u64) -> Option<String> {
    let per_sec = bps / 8;
    if per_sec == 0 {
        return None;
    }
    let secs = bytes / per_sec;
    Some(if secs < 60 {
        "under a minute".to_owned()
    } else {
        format!("about {}", seepd_core::units::human_secs(secs))
    })
}

#[cfg(test)]
mod tests {
    use seepd_core::ItemMeta;
    use seepd_edge::Playback;

    use super::*;

    fn ep(id: i64, series: &str, season: u32, n: u32) -> LibEntry {
        LibEntry {
            id,
            title: format!("{series} S{season:02}E{n:02}"),
            kind: "video".into(),
            state: "complete".into(),
            size: 100,
            have: 100,
            meta: ItemMeta {
                collection: Some("tv".into()),
                series: Some(series.into()),
                season: Some(season),
                episode: Some(n),
                name: Some(format!("Ep {n}")),
                ..ItemMeta::default()
            },
            cover: None,
            created_at: 1000 + id,
            playback: None,
            kept: false,
        }
    }

    fn played(mut e: LibEntry, position: f64, finished: bool, at: i64) -> LibEntry {
        e.playback = Some(Playback {
            position_secs: position,
            duration_secs: Some(1000.0),
            finished,
            updated_at: at,
        });
        e
    }

    #[test]
    fn weather_is_one_place_each_with_its_newest_forecast() {
        let cast = |id: i64, place: &str, date: &str| {
            let mut e = ep(id, place, 0, 0);
            e.kind = "file".into();
            e.meta.collection = Some("forecasts".into());
            e.meta.season = None;
            e.meta.episode = None;
            e.meta.date = Some(date.into());
            e
        };
        let mut late = cast(4, "Banff", "2026-12-03");
        late.state = "seeping".into();
        let entries = vec![
            cast(1, "Moab", "2026-11-30"),
            cast(2, "Moab", "2026-12-02"),
            cast(3, "Banff", "2026-12-01"),
            late,
        ];
        let places = forecast_places(&entries);
        let names: Vec<&str> = places.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Banff", "Moab"]);
        assert_eq!(places[0].latest, Some(3), "skips one still arriving");
        assert_eq!(places[0].older, 0);
        assert_eq!(places[1].latest, Some(2));
        assert_eq!(places[1].updated, "Updated 2026-12-02");
        assert_eq!(places[1].older, 1);
    }

    #[test]
    fn feed_is_newest_posted_first_with_channel_and_age() {
        let vid = |id: i64, channel: &str, date: &str| {
            let mut e = ep(id, channel, 0, 0);
            e.meta.collection = Some("socials".into());
            e.meta.season = None;
            e.meta.episode = None;
            e.meta.name = Some(format!("Video {id}"));
            e.meta.date = Some(date.into());
            e
        };
        let entries = vec![
            vid(1, "Alpha", "2026-11-01"),
            vid(2, "Beta", "2026-12-02T10:00:00"),
            vid(3, "Alpha", "2026-11-29"),
        ];
        let def = shelf_def("socials").unwrap();
        let now = days_from_civil(2026, 12, 2) * 86_400 + 3600;
        let cards = feed_cards(&entries, def, now);
        let titles: Vec<&str> = cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Video 2", "Video 3", "Video 1"]);
        assert_eq!(cards[0].subtitle, "Beta · Today");
        assert_eq!(cards[1].subtitle, "Alpha · 3 days ago");
        assert_eq!(cards[2].subtitle, "Alpha · 1 month ago");
    }

    #[test]
    fn shelves_by_meta_then_kind() {
        let mut e = ep(1, "A", 1, 1);
        assert_eq!(shelf_of(&e), "tv");
        e.meta = ItemMeta::default();
        assert_eq!(shelf_of(&e), "videos");
        e.kind = "audio".into();
        assert_eq!(shelf_of(&e), "audio");
        e.meta.collection = Some("weird".into());
        e.kind = "file".into();
        assert_eq!(shelf_of(&e), "files");
    }

    #[test]
    fn series_cards_and_page() {
        let mut arriving = ep(4, "Show", 2, 1);
        arriving.state = "seeping".into();
        arriving.have = 40;
        let all = vec![
            ep(1, "Show", 1, 2),
            played(ep(2, "Show", 1, 1), 990.0, true, 5000),
            ep(3, "Other Show", 1, 1),
            arriving,
        ];
        let tv = shelf_def("tv").unwrap();
        let cards = shelf_cards(&all, tv, 2000);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].title, "Show", "most recently added first");
        assert_eq!(cards[0].subtitle, "2 episodes · 1 unwatched");
        assert_eq!(cards[0].badge.as_deref(), Some("1 arriving"));
        assert_eq!(cards[0].href, "/shelf/tv?series=Show");

        let page = series_view(&all, tv, "Show").unwrap();
        assert_eq!(page.seasons.len(), 2);
        assert_eq!(page.seasons[0].label, "Season 1");
        assert_eq!(page.seasons[0].rows[0].name, "Ep 1", "episode order");
        assert!(page.seasons[0].rows[0].watched);
        assert_eq!(page.seasons[1].rows[0].meta, "Arriving 40%");
        assert!(!page.seasons[1].rows[0].playable);
        let up = page.next_up.unwrap();
        assert_eq!(up.href, "/items/1");
        assert_eq!(up.label, "Play S01E02 · Ep 2");
        assert_eq!(page.summary, "2 here · 1 unwatched · 1 on the way");
        assert!(series_view(&all, tv, "Nope").is_none());
    }

    #[test]
    fn continue_watching_and_next() {
        let all = vec![
            played(ep(1, "Show", 1, 1), 990.0, true, 5000),
            ep(2, "Show", 1, 2),
            played(ep(3, "Film", 0, 0), 300.0, false, 6000),
        ];
        assert_eq!(next_in_series(&all, 1).map(|e| e.id), Some(2));
        assert_eq!(next_in_series(&all, 2).map(|e| e.id), None);
        let cards = continue_watching(&all, 7000);
        assert_eq!(cards.len(), 2);
        // Peeking at the next one for a few seconds keeps it "up next".
        let mut peeked = all.clone();
        peeked[1] = played(ep(2, "Show", 1, 2), 4.0, false, 5500);
        assert_eq!(continue_watching(&peeked, 7000).len(), 2);
        assert_eq!(cards[0].href, "/items/3", "most recent first");
        assert_eq!(cards[0].percent, Some(30));
        assert_eq!(cards[1].href, "/items/2");
        assert_eq!(cards[1].badge.as_deref(), Some("Up next"));
    }

    #[test]
    fn estimates() {
        let entry = Entry {
            id: "1".into(),
            title: "t".into(),
            kind: "video".into(),
            group: None,
            size: Some(2_000_000_000),
            date: None,
            duration_secs: Some(3600),
        };
        let p = ProfileInfo {
            name: "video-480p".into(),
            kind: "video".into(),
            kbps: Some(270),
        };
        assert_eq!(estimate(&entry, None), Some(2_000_000_000));
        assert_eq!(estimate(&entry, Some(&p)), Some(121_500_000));
        let unknown = ProfileInfo { kbps: None, ..p };
        assert_eq!(estimate(&entry, Some(&unknown)), None);
        assert_eq!(
            eta_words(121_500_000, 500_000).as_deref(),
            Some("about 32m 24s")
        );
    }

    #[test]
    fn helpers() {
        assert_eq!(human_duration(42), "42 s");
        assert_eq!(human_duration(2520), "42 min");
        assert_eq!(human_duration(6120), "1h 42m");
        assert_eq!(initials("the big show"), "TB");
        assert_eq!(encode("A b&c"), "A%20b%26c");
        assert_eq!(
            file_url(3, "Ep 1 (cut).webm"),
            "/files/3/Ep%201%20%28cut%29.webm"
        );
    }
}
