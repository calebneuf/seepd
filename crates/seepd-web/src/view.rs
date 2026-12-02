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

/// Builds the live view from a status snapshot.
#[must_use]
pub fn live(status: &EdgeStatus) -> Live {
    let link = status.link.as_ref().filter(|l| l.is_fresh(status.now));
    let paused = status.paused_until.is_some();

    let mut incoming: Vec<Row> = status
        .items
        .iter()
        .filter(|i| is_incoming(i))
        .map(|i| Row {
            id: i.id,
            title: i.title.clone(),
            meta: if i.have == 0 {
                ByteSize(i.size).human()
            } else {
                format!(
                    "{} of {}",
                    ByteSize(i.have).human(),
                    ByteSize(i.size).human()
                )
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
            Some(eta) => format!("About {} to go at the current rate.", human_secs(eta)),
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
    }
}

/// One request on the queue page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestRow {
    /// Edge request ID.
    pub id: i64,
    /// Title.
    pub title: String,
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
            let (status, tone) = match (r.state.as_str(), r.hub_state.as_deref()) {
                ("queued", _) if connected => ("Sending to the hub", "working"),
                ("queued", _) => ("Waits for the link to the hub", "waiting"),
                ("refused", _) => ("The hub refused it", "failed"),
                (_, Some("fetching")) => ("The hub is downloading it", "working"),
                (_, Some("transforming")) => ("The hub is shrinking it", "working"),
                (_, Some("ready")) => ("Ready: seeping to you", "done"),
                (_, Some("failed")) => ("Failed on the hub", "failed"),
                (_, Some("cancelled")) => ("Cancelled on the hub", "failed"),
                _ => ("Queued on the hub", "waiting"),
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
                source: source.join(" · "),
                status: status.to_owned(),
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
        // 2 MB left at 20 kB/s.
        assert_eq!(v.detail, "About 1m 40s to go at the current rate.");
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
    }

    #[test]
    fn picks_players_by_extension() {
        assert_eq!(media_of("Talk.WEBM"), Media::Video);
        assert_eq!(media_of("ep.opus"), Media::Audio);
        assert_eq!(media_of("map.png"), Media::Image);
        assert_eq!(media_of("notes"), Media::Other);
    }
}
