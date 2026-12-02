//! Viewer preferences, kept in the edge database so every device in the van
//! shares them.

use anyhow::Result;
use seepd_core::Config;
use serde::Deserialize;

/// Playback speeds offered.
pub const SPEEDS: &[&str] = &["0.75", "1", "1.25", "1.5", "1.75", "2"];

/// What to do when opening something played before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// Offer "Resume from 12:34" or "Start over".
    Ask,
    /// Jump straight to where it was left.
    Always,
    /// Always start from the beginning.
    Never,
}

impl Resume {
    /// Stored and form value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Always => "always",
            Self::Never => "never",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::Ask,
        }
    }
}

/// The viewer settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    /// Resume behaviour.
    pub resume: Resume,
    /// Start the next episode when one ends.
    pub autoplay_next: bool,
    /// Seconds the "Up next" countdown runs.
    pub countdown_secs: u32,
    /// Default playback speed, one of [`SPEEDS`].
    pub speed: String,
    /// Seconds the back button skips.
    pub skip_back: u32,
    /// Seconds the forward button skips.
    pub skip_forward: u32,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            resume: Resume::Ask,
            autoplay_next: true,
            countdown_secs: 10,
            speed: "1".to_owned(),
            skip_back: 10,
            skip_forward: 30,
        }
    }
}

const KEYS: &[&str] = &[
    "pref.resume",
    "pref.autoplay_next",
    "pref.countdown",
    "pref.speed",
    "pref.skip_back",
    "pref.skip_forward",
];

/// Reads the preferences, falling back to defaults for anything unset or
/// out of range.
pub fn load(config: &Config) -> Result<Prefs> {
    let d = Prefs::default();
    let get = |k: &str| seepd_edge::ui_setting(config, k);
    let num = |v: Option<String>, lo: u32, hi: u32, default: u32| {
        v.and_then(|s| s.parse().ok())
            .filter(|n| (lo..=hi).contains(n))
            .unwrap_or(default)
    };
    Ok(Prefs {
        resume: get(KEYS[0])?.map_or(d.resume, |s| Resume::parse(&s)),
        autoplay_next: get(KEYS[1])?.map_or(d.autoplay_next, |s| s == "1"),
        countdown_secs: num(get(KEYS[2])?, 0, 60, d.countdown_secs),
        speed: get(KEYS[3])?
            .filter(|s| SPEEDS.contains(&s.as_str()))
            .unwrap_or(d.speed),
        skip_back: num(get(KEYS[4])?, 5, 120, d.skip_back),
        skip_forward: num(get(KEYS[5])?, 5, 300, d.skip_forward),
    })
}

/// The settings form, as posted.
#[derive(Debug, Deserialize)]
pub struct PrefsForm {
    resume: String,
    /// Checkbox: present when ticked.
    autoplay_next: Option<String>,
    countdown: u32,
    speed: String,
    skip_back: u32,
    skip_forward: u32,
}

/// Saves the form, clamping numbers into sensible ranges.
pub fn save(config: &Config, form: &PrefsForm) -> Result<()> {
    let resume = Resume::parse(&form.resume).as_str().to_owned();
    let autoplay = if form.autoplay_next.is_some() {
        "1"
    } else {
        "0"
    };
    let countdown = form.countdown.min(60).to_string();
    let speed = if SPEEDS.contains(&form.speed.as_str()) {
        form.speed.clone()
    } else {
        "1".to_owned()
    };
    let back = form.skip_back.clamp(5, 120).to_string();
    let forward = form.skip_forward.clamp(5, 300).to_string();
    seepd_edge::set_ui_settings(
        config,
        &[
            (KEYS[0], Some(&resume)),
            (KEYS[1], Some(autoplay)),
            (KEYS[2], Some(&countdown)),
            (KEYS[3], Some(&speed)),
            (KEYS[4], Some(&back)),
            (KEYS[5], Some(&forward)),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_clamping() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.general.data_dir = tmp.path().to_path_buf();
        assert_eq!(load(&config).unwrap(), Prefs::default());
        save(
            &config,
            &PrefsForm {
                resume: "always".into(),
                autoplay_next: None,
                countdown: 999,
                speed: "1.5".into(),
                skip_back: 1,
                skip_forward: 45,
            },
        )
        .unwrap();
        let p = load(&config).unwrap();
        assert_eq!(p.resume, Resume::Always);
        assert!(!p.autoplay_next);
        assert_eq!(p.countdown_secs, 60);
        assert_eq!(p.speed, "1.5");
        assert_eq!(p.skip_back, 5);
        assert_eq!(p.skip_forward, 45);
    }
}
