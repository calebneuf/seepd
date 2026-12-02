//! Turning edge status into what the page says.
//!
//! Pure functions, so the wording can be tested without a server.

use seepd_core::units::human_secs;
use seepd_core::{ByteSize, Rate};
use seepd_edge::{EdgeStatus, ItemStatus, PAUSED_INDEFINITELY, RequestStatus};

/// Extra round-trip time that counts as "the link is busy" for the wording.
const QUEUEING_MS: u64 = 50;

/// What the live part of the page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    /// Whether a hub is paired at all.
    pub paired: bool,
    /// The headline sentence.
    pub headline: String,
    /// One line under the headline, or empty.
    pub detail: String,
    /// `seeping`, `idle`, `paused`, `offline`, or `stopped`: drives colour.
    pub mood: &'static str,
    /// Received rate as a share of the cap, 0–100.
    pub tide_pct: u8,
    /// Plain-text reading of the tide line, or empty when not moving.
    pub tide_label: String,
    /// Whether the pause controls should offer "Resume".
    pub paused: bool,
    /// Items still arriving, oldest work first.
    pub incoming: Vec<Row>,
    /// Recent receive rate, when the seeper is running.
    pub graph: Option<Graph>,
    /// Finished items, newest first.
    pub library: Vec<Row>,
}

/// One item in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Edge item ID.
    pub id: i64,
    /// Title.
    pub title: String,
    /// Short description: size, or progress for incoming items.
    pub meta: String,
    /// 0–100.
    pub percent: u8,
    /// `waiting` or `arriving` for incoming items; the kind for library ones.
    pub state: String,
}

fn count_words(n: usize) -> String {
    const WORDS: [&str; 10] = [
        "No", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine",
    ];
    WORDS
        .get(n)
        .map_or_else(|| n.to_string(), |w| (*w).to_owned())
}

fn percent(have: u64, size: u64) -> u8 {
    u8::try_from(
        have.saturating_mul(100)
            .checked_div(size)
            .unwrap_or(100)
            .min(100),
    )
    .unwrap_or(100)
}

fn is_incoming(item: &ItemStatus) -> bool {
    item.state == "pending" || item.state == "seeping"
}

/// A speed graph, drawn as SVG in a 300×60 box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    /// `points` for the line.
    pub line: String,
    /// `points` for the filled area under it.
    pub area: String,
    /// Height of the cap line, if there is a cap.
    pub cap_y: Option<u32>,
    /// `Now 320 kbps`.
    pub now: String,
    /// `Average 290 kbps`, or empty.
    pub average: String,
    /// `Peak 410 kbps`.
    pub peak: String,
    /// `Last 5 min`.
    pub span: String,
}

const GRAPH_W: u64 = 300;
const GRAPH_H: u64 = 60;

/// Builds the graph from link stats. `None` until there are two samples.
#[must_use]
pub fn graph(link: &seepd_edge::LinkStats) -> Option<Graph> {
    let h = &link.history_kbps;
    if h.len() < 2 {
        return None;
    }
    let peak = u64::from(h.iter().copied().max().unwrap_or(0));
    let cap = link.ceiling_bps / 1000;
    // Scale to the cap when there is one, so the headroom shows.
    let top = peak.max(cap).max(1);
    let step = GRAPH_W as f64 / (h.len() - 1) as f64;
    let y = |kbps: u64| GRAPH_H as f64 - (kbps.min(top) as f64 / top as f64) * (GRAPH_H - 2) as f64;
    let line: Vec<String> = h
        .iter()
        .enumerate()
        .map(|(i, v)| format!("{:.1},{:.1}", i as f64 * step, y(u64::from(*v))))
        .collect();
    let line = line.join(" ");
    let area = format!("0,{GRAPH_H} {line} {GRAPH_W},{GRAPH_H}");
    let span_secs = u64::from(link.sample_secs.max(1)) * (h.len() as u64 - 1);
    Some(Graph {
        line,
        area,
        cap_y: (cap > 0 && cap >= peak).then(|| y(cap).round() as u32),
        now: format!("Now {}", Rate(link.throughput_bps).human()),
        average: if link.average_bps > 0 {
            format!("Average {}", Rate(link.average_bps).human())
        } else {
            String::new()
        },
        peak: format!("Peak {}", Rate(peak * 1000).human()),
        span: format!("Last {}", human_secs(span_secs)),
    })
}

/// The small rate readout in the corner: text and a mood for colour.
#[must_use]
pub fn speed_now(status: &EdgeStatus) -> (String, &'static str) {
    match status.link.as_ref().filter(|l| l.is_fresh(status.now)) {
        _ if status.hub.is_none() => ("Not paired".to_owned(), "stopped"),
        None => ("Not running".to_owned(), "stopped"),
        Some(l) if l.state == "offline" => ("Offline".to_owned(), "offline"),
        Some(l) if l.state == "paused" => ("Paused".to_owned(), "paused"),
        Some(l) if l.state == "seeping" => {
            (format!("↓ {}", Rate(l.throughput_bps).human()), "seeping")
        }
        Some(_) => ("Idle".to_owned(), "idle"),
    }
}

/// Builds the live view from a status snapshot.
#[must_use]
pub fn live(status: &EdgeStatus) -> Live {
    let link = status.link.as_ref().filter(|l| l.is_fresh(status.now));
    let paused = status.paused_until.is_some();

    // Bytes per second to estimate with: the recent average, steadier than
    // the instant rate.
    let rate = link
        .filter(|l| l.state == "seeping" || l.state == "idle")
        .map_or(0, |l| l.estimate_bps() / 8);
    let mut incoming: Vec<Row> = status
        .items
        .iter()
        .filter(|i| is_incoming(i))
        .map(|i| Row {
            id: i.id,
            title: i.title.clone(),
            meta: if i.have == 0 && i.state != "seeping" {
                ByteSize(i.size).human()
            } else {
                let mut s = format!(
                    "{} of {}",
                    ByteSize(i.have).human(),
                    ByteSize(i.size).human()
                );
                if let Some(start) = i.started_at {
                    let elapsed = u64::try_from(status.now - start).unwrap_or(0);
                    s.push_str(&format!(" · {} elapsed", human_secs(elapsed)));
                }
                if let Some(left) = (i.size.saturating_sub(i.have)).checked_div(rate) {
                    s.push_str(&format!(" · about {} left", human_secs(left)));
                }
                s
            },
            percent: percent(i.have, i.size),
            state: if i.state == "seeping" {
                "arriving"
            } else {
                "waiting"
            }
            .to_owned(),
        })
        .collect();
    // Status lists newest first; the seeper works oldest first.
    incoming.reverse();
    // Waiting items: when they should start, from what's ahead of them.
    if rate > 0 {
        let sizes: std::collections::HashMap<i64, u64> = status
            .items
            .iter()
            .map(|i| (i.id, i.size.saturating_sub(i.have)))
            .collect();
        let mut ahead = 0u64;
        for row in &mut incoming {
            let left = sizes.get(&row.id).copied().unwrap_or(0);
            if row.state == "waiting" && ahead > 0 {
                row.meta.push_str(&format!(
                    " · starts in about {}",
                    human_secs(ahead.checked_div(rate).unwrap_or(0))
                ));
            }
            ahead += left;
        }
    }

    let library: Vec<Row> = status
        .items
        .iter()
        .filter(|i| i.state == "complete")
        .map(|i| Row {
            id: i.id,
            title: i.title.clone(),
            meta: match i.kind.as_str() {
                "video" => format!("Video, {}", ByteSize(i.size).human()),
                "audio" => format!("Audio, {}", ByteSize(i.size).human()),
                "image" => format!("Image, {}", ByteSize(i.size).human()),
                _ => ByteSize(i.size).human(),
            },
            percent: 100,
            state: i.kind.clone(),
        })
        .collect();

    let n = incoming.len();
    let things = if n == 1 { "thing" } else { "things" };
    let (headline, detail, mood) = if status.hub.is_none() {
        (
            "Not connected to a hub yet.".to_owned(),
            "On the hub, run seepd hub pair and paste the code it prints.".to_owned(),
            "idle",
        )
    } else if paused {
        let until = match status.paused_until {
            Some(PAUSED_INDEFINITELY) | None => "Resumes when you say so.".to_owned(),
            Some(t) => format!(
                "Resumes by itself in {}.",
                human_secs(u64::try_from(t - status.now).unwrap_or(0))
            ),
        };
        let waiting = if n == 0 {
            String::new()
        } else {
            format!(" {} {things} waiting.", count_words(n))
        };
        (
            "Seeping is paused.".to_owned(),
            format!("{until}{waiting}"),
            "paused",
        )
    } else if link.is_some_and(|l| l.state == "offline") {
        let waiting = if n == 0 {
            "Nothing waiting.".to_owned()
        } else {
            format!("{} {things} waiting.", count_words(n))
        };
        (
            waiting,
            "Can't reach the hub right now. seepd keeps retrying on its own.".to_owned(),
            "offline",
        )
    } else if n > 0 && link.is_none() {
        (
            format!("{} {things} waiting.", count_words(n)),
            "The seeper isn't running. Start it with seepd edge.".to_owned(),
            "stopped",
        )
    } else if n > 0 {
        let verb = if n == 1 { "is" } else { "are" };
        let detail = match status.eta_secs() {
            Some(eta) => format!(
                "About {} to go at the recent average rate.",
                human_secs(eta)
            ),
            None => "Waiting for the link to open up.".to_owned(),
        };
        (
            format!("{} {things} {verb} seeping in.", count_words(n)),
            detail,
            "seeping",
        )
    } else if library.is_empty() {
        (
            "Nothing here yet.".to_owned(),
            "Pick something to fetch under Get more.".to_owned(),
            "idle",
        )
    } else {
        ("Everything has arrived.".to_owned(), String::new(), "idle")
    };

    let (tide_pct, tide_label) = match link {
        Some(l) if l.ceiling_bps > 0 && mood == "seeping" => (
            u8::try_from((l.throughput_bps.saturating_mul(100) / l.ceiling_bps).min(100))
                .unwrap_or(100),
            {
                let mut s = format!(
                    "Receiving {} of a {} cap",
                    Rate(l.throughput_bps).human(),
                    Rate(l.ceiling_bps).human()
                );
                // Only claim to be yielding when the probes show queueing;
                // a low rate alone may just be the controller warming up.
                let queueing = matches!((l.rtt_ms, l.base_rtt_ms), (Some(rtt), Some(base)) if rtt >= base + QUEUEING_MS);
                if queueing && l.rate_bps < l.ceiling_bps * 9 / 10 {
                    s.push_str(", holding back for other traffic");
                }
                if let Some(rtt) = l.rtt_ms {
                    s.push_str(&format!(", {rtt} ms round trip"));
                }
                s
            },
        ),
        _ => (0, String::new()),
    };

    Live {
        paired: status.hub.is_some(),
        headline,
        detail,
        mood,
        tide_pct,
        tide_label,
        paused,
        incoming,
        library,
        graph: link.and_then(graph),
    }
}

/// One request on the queue page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestRow {
    /// Edge request ID.
    pub id: i64,
    /// Title.
    pub title: String,
    /// Player link once it has arrived, else empty.
    pub href: String,
    /// `Plex · Demo Show · video-480p`.
    pub source: String,
    /// Where it is, in words.
    pub status: String,
    /// `waiting`, `working`, `done`, or `failed`: drives colour.
    pub tone: &'static str,
    /// `≈ 120 MB`, or empty.
    pub estimate: String,
    /// What went wrong, if anything.
    pub error: Option<String>,
    /// Can be removed from the list.
    pub can_forget: bool,
    /// Can be sent again.
    pub can_retry: bool,
}

/// Rows for the queue page, newest first.
#[must_use]
pub fn request_rows(requests: &[RequestStatus], connected: bool) -> Vec<RequestRow> {
    requests
        .iter()
        .map(|r| {
            // Once the hub has published it, this edge's own copy says
            // more than the hub's "ready".
            let here = r.item.as_ref();
            let (status, tone): (String, &'static str) = match (
                r.state.as_str(),
                r.hub_state.as_deref(),
                here.map(|i| i.state.as_str()),
            ) {
                (_, _, Some("complete")) => ("Here".into(), "done"),
                (_, _, Some("seeping")) => {
                    let i = here.map_or((0, 0), |i| (i.have, i.size));
                    (format!("Seeping in, {}%", percent(i.0, i.1)), "working")
                }
                (_, _, Some("pending")) => ("Waiting its turn to seep".into(), "waiting"),
                (_, _, Some("evicted")) => ("Deleted from this edge".into(), "done"),
                ("queued", _, _) if connected => ("Sending to the hub".into(), "working"),
                ("queued", _, _) => ("Waits for the link to the hub".into(), "waiting"),
                ("refused", _, _) => ("The hub refused it".into(), "failed"),
                (_, Some("fetching"), _) => ("The hub is downloading it".into(), "working"),
                (_, Some("transforming"), _) => ("The hub is shrinking it".into(), "working"),
                (_, Some("ready"), _) => ("Ready on the hub, on its way".into(), "working"),
                (_, Some("failed"), _) => ("Failed on the hub".into(), "failed"),
                (_, Some("cancelled"), _) => ("Cancelled on the hub".into(), "failed"),
                _ => ("Queued on the hub".into(), "waiting"),
            };
            let mut source = vec![r.module.clone()];
            source.extend(r.group.clone());
            source.extend(r.profile.clone().map(|p| {
                if p == "none" {
                    "original".to_owned()
                } else {
                    p
                }
            }));
            let failed = tone == "failed";
            RequestRow {
                id: r.id,
                title: r.title.clone(),
                href: here
                    .filter(|i| i.state == "complete")
                    .map(|i| format!("/items/{}", i.id))
                    .unwrap_or_default(),
                source: source.join(" · "),
                status,
                tone,
                estimate: r
                    .estimate_bytes
                    .map(|b| format!("≈ {}", ByteSize(b).human()))
                    .unwrap_or_default(),
                error: r.error.clone().filter(|_| failed),
                can_forget: r.state == "queued" || r.is_settled(),
                can_retry: failed,
            }
        })
        .collect()
}

/// How the player should show a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Media {
    /// `<video>`.
    Video,
    /// `<audio>`.
    Audio,
    /// `<img>`.
    Image,
    /// A self-contained page (forecast), shown in a sandboxed frame.
    Page,
    /// An offline map region, shown with the map viewer.
    Map,
    /// Download link only.
    Other,
}

/// Picks the player from the file name.
#[must_use]
pub fn media_of(name: &str) -> Media {
    match seepd_core::manifest::kind_of_file_name(name) {
        "video" => Media::Video,
        "audio" => Media::Audio,
        "image" => Media::Image,
        "page" => Media::Page,
        "map" => Media::Map,
        _ => Media::Other,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use seepd_edge::LinkStats;

    use super::*;

    fn item(id: i64, state: &str, size: u64, have: u64) -> ItemStatus {
        ItemStatus {
            id,
            title: format!("item {id}"),
            kind: "file".into(),
            state: state.into(),
            size,
            have,
            started_at: None,
        }
    }

    fn status(items: Vec<ItemStatus>) -> EdgeStatus {
        EdgeStatus {
            hub: Some("hub".into()),
            items,
            library: PathBuf::new(),
            paused_until: None,
            link: Some(LinkStats {
                state: "seeping".into(),
                rate_bps: 200_000,
                ceiling_bps: 400_000,
                throughput_bps: 160_000,
                rtt_ms: Some(148),
                base_rtt_ms: Some(40),
                updated_at: 1000,
                error: None,
                history_kbps: vec![100, 300, 160],
                sample_secs: 2,
                average_bps: 100_000,
            }),
            now: 1000,
        }
    }

    #[test]
    fn seeping_headline_with_eta_and_tide() {
        let s = status(vec![
            item(2, "pending", 1_000_000, 0),
            item(1, "seeping", 2_000_000, 1_000_000),
        ]);
        let v = live(&s);
        assert_eq!(v.headline, "Two things are seeping in.");
        // 2 MB left at the 100 kbps average (12.5 kB/s), not the current rate.
        assert_eq!(v.detail, "About 2m 40s to go at the recent average rate.");
        assert_eq!(v.incoming[0].meta, "1.0 MB of 2.0 MB · about 1m 20s left");
        assert_eq!(v.incoming[1].meta, "1.0 MB · starts in about 1m 20s");
        let g = v.graph.unwrap();
        assert_eq!(g.peak, "Peak 300 kbps");
        assert_eq!(g.average, "Average 100 kbps");
        assert_eq!(g.span, "Last 4s");
        assert_eq!(g.cap_y, Some(2), "cap of 400 kbps near the top");
        assert!(g.line.starts_with("0.0,"));
        assert_eq!(v.tide_pct, 40);
        assert_eq!(
            v.tide_label,
            "Receiving 160 kbps of a 400 kbps cap, holding back for other traffic, 148 ms round trip"
        );
        assert_eq!(v.incoming[0].id, 1, "oldest work first");
        assert_eq!(v.incoming[0].state, "arriving");
        assert_eq!(v.incoming[0].percent, 50);
    }

    #[test]
    fn warming_up_is_not_called_yielding() {
        let mut s = status(vec![item(1, "seeping", 10, 5)]);
        if let Some(l) = s.link.as_mut() {
            l.rtt_ms = Some(41);
        }
        assert_eq!(
            live(&s).tide_label,
            "Receiving 160 kbps of a 400 kbps cap, 41 ms round trip"
        );
    }

    #[test]
    fn rows_read_naturally() {
        let mut done = item(1, "complete", 954_300, 954_300);
        done.kind = "video".into();
        let s = status(vec![item(2, "pending", 4_000_000, 0), done]);
        let v = live(&s);
        assert_eq!(
            v.incoming[0].meta, "4.0 MB",
            "no \"0 B of\" for waiting items"
        );
        assert_eq!(v.library[0].meta, "Video, 954.3 kB");
    }

    #[test]
    fn other_states() {
        let mut s = status(vec![item(1, "complete", 10, 10)]);
        assert_eq!(live(&s).headline, "Everything has arrived.");
        assert_eq!(live(&s).library.len(), 1);

        s.items = vec![item(1, "pending", 10, 0)];
        s.paused_until = Some(1000 + 3600);
        let v = live(&s);
        assert_eq!(v.headline, "Seeping is paused.");
        assert_eq!(v.detail, "Resumes by itself in 1h 0m. One thing waiting.");
        assert_eq!(v.tide_label, "");

        s.paused_until = None;
        if let Some(l) = s.link.as_mut() {
            l.state = "offline".into();
        }
        assert_eq!(live(&s).headline, "One thing waiting.");
        assert_eq!(live(&s).mood, "offline");

        s.now = 5000; // stats are stale: seeper not running
        assert_eq!(live(&s).mood, "stopped");

        s.hub = None;
        assert_eq!(live(&s).headline, "Not connected to a hub yet.");
        assert!(!live(&s).paired);
    }

    #[test]
    fn request_rows_read_naturally() {
        let req = |state: &str, hub: Option<&str>| RequestStatus {
            id: 1,
            module: "plex".into(),
            entry_id: "9".into(),
            title: "Film".into(),
            kind: "video".into(),
            group: None,
            profile: Some("video-480p".into()),
            estimate_bytes: Some(120_000_000),
            state: state.into(),
            hub_task_id: None,
            hub_state: hub.map(str::to_owned),
            error: Some("boom".into()),
            created_at: 0,
            updated_at: 0,
            item: None,
        };
        let rows = request_rows(
            &[
                req("queued", None),
                req("sent", Some("transforming")),
                req("sent", Some("failed")),
            ],
            false,
        );
        assert_eq!(rows[0].status, "Waits for the link to the hub");
        assert!(rows[0].can_forget && !rows[0].can_retry);
        assert_eq!(rows[0].error, None, "errors only show on failures");
        assert_eq!(rows[1].status, "The hub is shrinking it");
        assert!(!rows[1].can_forget, "can't forget work in progress");
        assert_eq!(rows[1].source, "plex · video-480p");
        assert_eq!(rows[1].estimate, "≈ 120.0 MB");
        assert_eq!(rows[2].tone, "failed");
        assert!(rows[2].can_retry && rows[2].can_forget);
        assert_eq!(rows[2].error.as_deref(), Some("boom"));

        // The hub's "ready" gives way to this edge's own progress.
        let mut ready = req("sent", Some("ready"));
        assert_eq!(
            request_rows(std::slice::from_ref(&ready), true)[0].status,
            "Ready on the hub, on its way"
        );
        ready.item = Some(seepd_edge::ArrivedItem {
            id: 7,
            state: "seeping".into(),
            size: 200,
            have: 50,
        });
        assert_eq!(
            request_rows(std::slice::from_ref(&ready), true)[0].status,
            "Seeping in, 25%"
        );
        if let Some(i) = ready.item.as_mut() {
            i.state = "complete".into();
        }
        let row = &request_rows(std::slice::from_ref(&ready), true)[0];
        assert_eq!((row.status.as_str(), row.tone), ("Here", "done"));
        assert_eq!(row.href, "/items/7");
    }

    #[test]
    fn picks_players_by_extension() {
        assert_eq!(media_of("Talk.WEBM"), Media::Video);
        assert_eq!(media_of("ep.opus"), Media::Audio);
        assert_eq!(media_of("map.png"), Media::Image);
        assert_eq!(media_of("notes"), Media::Other);
    }
}
