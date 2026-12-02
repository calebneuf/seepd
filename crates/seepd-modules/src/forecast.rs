//! `forecast`: weather for places you list, from Open-Meteo's free API
//! (open data, no key). Each fetch makes one small, self-contained page
//! (a few kB, no scripts): now, the next 48 hours, and 7 days.
//!
//! Browse: the configured places. Fetch an entry by its name, or any spot
//! as `lat,lon` (e.g. `38.57,-109.55`). The hub refetches every place on
//! the module's `refresh` interval, and the edge keeps only the newest
//! forecast for each place.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use reqwest::Client;
use seepd_core::ItemMeta;
use seepd_core::api::Entry;
use seepd_core::module::{ForecastModule, Place, Units};
use serde_json::Value;

use crate::{Fetched, http};

const DEFAULT_API: &str = "https://api.open-meteo.com";

#[derive(Debug)]
pub struct Forecast {
    http: Client,
    api: String,
    places: Vec<Place>,
    units: Units,
    aurora: bool,
    swpc: String,
}

impl Forecast {
    pub fn new(cfg: &ForecastModule) -> Result<Self> {
        for p in &cfg.places {
            check_coords(p.lat.0, p.lon.0).with_context(|| format!("place {:?}", p.name))?;
        }
        Ok(Self {
            http: http::client()?,
            api: cfg
                .api
                .clone()
                .unwrap_or_else(|| DEFAULT_API.to_owned())
                .trim_end_matches('/')
                .to_owned(),
            places: cfg.places.clone(),
            units: cfg.units,
            aurora: cfg.aurora,
            swpc: cfg
                .aurora_api
                .clone()
                .unwrap_or_else(|| SWPC.to_owned())
                .trim_end_matches('/')
                .to_owned(),
        })
    }

    pub async fn list(&self, query: Option<&str>, _limit: usize) -> Result<Vec<Entry>> {
        Ok(self
            .places
            .iter()
            .filter(|p| crate::matches(query, &[Some(&p.name)]))
            .map(|p| Entry {
                id: p.name.clone(),
                title: format!("{} forecast", p.name),
                kind: "page".into(),
                group: Some(format!("{:.3}, {:.3}", p.lat.0, p.lon.0)),
                size: Some(12_000),
                date: None,
                duration_secs: None,
            })
            .collect())
    }

    /// Every configured place's ID, for scheduled refreshes.
    pub fn all_ids(&self) -> Vec<String> {
        self.places.iter().map(|p| p.name.clone()).collect()
    }

    fn place(&self, id: &str) -> Result<(String, f64, f64)> {
        if let Some(p) = self.places.iter().find(|p| p.name == id) {
            return Ok((p.name.clone(), p.lat.0, p.lon.0));
        }
        let (lat, lon) = id
            .split_once(',')
            .and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)))
            .with_context(|| format!("no place {id:?}; use a configured name or `lat,lon`"))?;
        check_coords(lat, lon)?;
        Ok((format!("{lat:.3}, {lon:.3}"), lat, lon))
    }

    pub async fn fetch(&self, id: &str, dir: &Path) -> Result<Fetched> {
        let (name, lat, lon) = self.place(id)?;
        let mut query = vec![
            ("latitude", lat.to_string()),
            ("longitude", lon.to_string()),
            ("timezone", "auto".to_owned()),
            ("forecast_days", "7".to_owned()),
            (
                "current",
                "temperature_2m,apparent_temperature,weather_code,wind_speed_10m,\
                 wind_gusts_10m,is_day,relative_humidity_2m"
                    .to_owned(),
            ),
            (
                "hourly",
                "temperature_2m,precipitation_probability,weather_code,wind_speed_10m,is_day"
                    .to_owned(),
            ),
            (
                "daily",
                "weather_code,temperature_2m_max,temperature_2m_min,precipitation_sum,\
                 precipitation_probability_max,wind_speed_10m_max,wind_gusts_10m_max,\
                 sunrise,sunset,uv_index_max"
                    .to_owned(),
            ),
        ];
        if self.units == Units::Imperial {
            query.push(("temperature_unit", "fahrenheit".to_owned()));
            query.push(("wind_speed_unit", "mph".to_owned()));
            query.push(("precipitation_unit", "inch".to_owned()));
        }
        let reply = http::json(
            self.http
                .get(format!("{}/v1/forecast", self.api))
                .query(&query),
        )
        .await?;
        if reply.get("error").and_then(Value::as_bool) == Some(true) {
            bail!(
                "forecast service: {}",
                http::str_of(&reply, "reason").unwrap_or_default()
            );
        }
        // Aurora is extra: if NOAA can't be reached, the forecast still goes.
        let aurora = if self.aurora {
            match self.aurora(lat, lon).await {
                Ok(a) => Some(a),
                Err(e) => {
                    tracing::warn!("aurora outlook left out: {e:#}");
                    None
                }
            }
        } else {
            None
        };
        let page = render(&name, &reply, aurora.as_ref());
        let glance = glance(&reply);
        let path = dir.join(format!("{} forecast.html", crate::safe_file_name(&name)));
        tokio::fs::write(&path, page).await?;
        let date = reply
            .pointer("/current/time")
            .and_then(Value::as_str)
            .map(|t| t.chars().take(10).collect());
        Ok(Fetched {
            path,
            parts: Vec::new(),
            title: format!("{name} forecast"),
            kind: Some("page".into()),
            owned: true,
            meta: ItemMeta {
                collection: Some("forecasts".into()),
                series: Some(name.clone()),
                name: Some(format!("{name} forecast")),
                date,
                latest_only: true,
                ..ItemMeta::default()
            }
            .with_summary(glance.as_deref()),
            cover: None,
        })
    }
}

fn check_coords(lat: f64, lon: f64) -> Result<()> {
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        bail!("coordinates out of range: {lat}, {lon}");
    }
    Ok(())
}

/// WMO weather code in words.
fn sky(code: i64) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mostly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 | 48 => "Fog",
        51 | 53 | 55 => "Drizzle",
        56 | 57 => "Freezing drizzle",
        61 => "Light rain",
        63 => "Rain",
        65 => "Heavy rain",
        66 | 67 => "Freezing rain",
        71 => "Light snow",
        73 => "Snow",
        75 => "Heavy snow",
        77 => "Snow grains",
        80..=82 => "Showers",
        85 | 86 => "Snow showers",
        95 => "Thunderstorm",
        96 | 99 => "Thunderstorm, hail",
        _ => "—",
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn arr<'a>(v: &'a Value, path: &str) -> &'a [Value] {
    v.pointer(path)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn num(v: Option<&Value>) -> String {
    match v.and_then(Value::as_f64) {
        Some(n) if n.fract().abs() < 0.05 || n.abs() >= 10.0 => format!("{n:.0}"),
        Some(n) => format!("{n:.1}"),
        None => "—".into(),
    }
}

fn unit<'a>(v: &'a Value, path: &str) -> &'a str {
    v.pointer(path).and_then(Value::as_str).unwrap_or("")
}

/// `2026-12-02T14:00` → `14:00`.
fn clock(t: &str) -> &str {
    t.split_once('T').map_or(t, |(_, c)| c)
}

/// `2026-12-02` → `Tue 2`.
fn day(date: &str) -> String {
    match date.parse::<jiff::civil::Date>() {
        Ok(d) => format!("{} {}", &format!("{:?}", d.weekday())[..3], d.day()),
        Err(_) => date.to_owned(),
    }
}

/// Weather icons, drawn once and reused (`<use href="#sun">`). Plain SVG,
/// no scripts or outside files, so they show offline and in the sandbox.
const ICONS: &str = r##"<svg width="0" height="0" style="position:absolute" aria-hidden="true"><defs>
<symbol id="sun" viewBox="0 0 64 64"><circle cx="32" cy="32" r="11" fill="#f6b73c"/><path d="M32 7v8M32 49v8M7 32h8M49 32h8M14.3 14.3l5.6 5.6M44.1 44.1l5.6 5.6M14.3 49.7l5.6-5.6M44.1 19.9l5.6-5.6" stroke="#f6b73c" stroke-width="4" stroke-linecap="round"/></symbol>
<symbol id="moon" viewBox="0 0 64 64"><path d="M38 11a21 21 0 1 0 15 36 23 23 0 0 1-15-36z" fill="#dfe5f2"/></symbol>
<symbol id="cloud" viewBox="0 0 64 64"><path d="M19 47h27a11 11 0 0 0 1.6-21.9A15 15 0 0 0 19.4 22.5 12.3 12.3 0 0 0 19 47z" fill="#c7d2d9"/></symbol>
<symbol id="cloud-dark" viewBox="0 0 64 64"><path d="M19 47h27a11 11 0 0 0 1.6-21.9A15 15 0 0 0 19.4 22.5 12.3 12.3 0 0 0 19 47z" fill="#8e9ca6"/></symbol>
<symbol id="partly" viewBox="0 0 64 64"><use href="#sun" x="-10" y="-12" width="52" height="52"/><use href="#cloud" x="4" y="6" width="60" height="60"/></symbol>
<symbol id="partly-night" viewBox="0 0 64 64"><use href="#moon" x="-8" y="-10" width="50" height="50"/><use href="#cloud" x="4" y="6" width="60" height="60"/></symbol>
<symbol id="overcast" viewBox="0 0 64 64"><use href="#cloud-dark" x="-6" y="-8" width="56" height="56"/><use href="#cloud" x="4" y="4" width="60" height="60"/></symbol>
<symbol id="fog" viewBox="0 0 64 64"><use href="#cloud" y="-8" width="64" height="64"/><path d="M14 46h36M18 53h28" stroke="#aab6bd" stroke-width="4" stroke-linecap="round"/></symbol>
<symbol id="drizzle" viewBox="0 0 64 64"><use href="#cloud" y="-8" width="64" height="64"/><path d="M24 46v4M34 46v4M44 46v4M29 54v3M39 54v3" stroke="#5aa9e6" stroke-width="3.5" stroke-linecap="round"/></symbol>
<symbol id="rain" viewBox="0 0 64 64"><use href="#cloud-dark" y="-8" width="64" height="64"/><path d="M24 45l-4 10M34 45l-4 10M44 45l-4 10" stroke="#4aa3ea" stroke-width="4" stroke-linecap="round"/></symbol>
<symbol id="snow" viewBox="0 0 64 64"><use href="#cloud" y="-8" width="64" height="64"/><g fill="#eaf4fb" stroke="#9ec9e8" stroke-width="1"><circle cx="23" cy="48" r="3"/><circle cx="34" cy="53" r="3"/><circle cx="45" cy="48" r="3"/><circle cx="28" cy="58" r="2.5"/><circle cx="40" cy="59" r="2.5"/></g></symbol>
<symbol id="aurora" viewBox="0 0 64 64"><path d="M6 40c10-18 18-22 26-14s16 6 26-12" stroke="#5ee0a0" stroke-width="5" fill="none" stroke-linecap="round"/><path d="M6 50c10-14 18-16 26-9s16 4 26-10" stroke="#5ec8e0" stroke-width="4" fill="none" stroke-linecap="round" opacity=".8"/><path d="M8 30c9-14 16-18 24-11s15 4 24-12" stroke="#b58cf0" stroke-width="3" fill="none" stroke-linecap="round" opacity=".7"/><circle cx="14" cy="12" r="1.5" fill="#fff"/><circle cx="48" cy="44" r="1.2" fill="#fff"/><circle cx="30" cy="8" r="1" fill="#fff"/></symbol>
<symbol id="thunder" viewBox="0 0 64 64"><use href="#cloud-dark" y="-8" width="64" height="64"/><path d="M33 40l-8 12h7l-4 10 13-15h-7l4-7z" fill="#f6c93c"/></symbol>
</defs></svg>"##;

/// The icon for a WMO weather code, by day or night.
fn icon(code: i64, day: bool) -> &'static str {
    match code {
        0 | 1 if day => "sun",
        0 | 1 => "moon",
        2 if day => "partly",
        2 => "partly-night",
        3 => "overcast",
        45 | 48 => "fog",
        51..=57 => "drizzle",
        61..=67 | 80..=82 => "rain",
        71..=77 | 85 | 86 => "snow",
        95..=99 => "thunder",
        _ => "cloud",
    }
}

fn icon_svg(code: i64, day: bool, class: &str, label: &str) -> String {
    format!(
        r##"<svg class="{class}" viewBox="0 0 64 64" role="img" aria-label="{}"><use href="#{}"/></svg>"##,
        escape(label),
        icon(code, day)
    )
}

/// One line for the edge's list of places: `-3° Clear · feels -8° · today
/// -10° to 4°`. `None` if the reply has no current temperature.
fn glance(r: &Value) -> Option<String> {
    let deg = |v: Option<&Value>| v.and_then(Value::as_f64).map(|n| format!("{n:.0}°"));
    let cur = |k: &str| r.pointer(&format!("/current/{k}"));
    let mut parts = vec![format!(
        "{} {}",
        deg(cur("temperature_2m"))?,
        sky(cur("weather_code").and_then(Value::as_i64).unwrap_or(-1))
    )];
    parts.extend(deg(cur("apparent_temperature")).map(|f| format!("feels {f}")));
    let today = |k: &str| deg(arr(r, &format!("/daily/{k}")).first());
    if let (Some(lo), Some(hi)) = (today("temperature_2m_min"), today("temperature_2m_max")) {
        parts.push(format!("today {lo} to {hi}"));
    }
    Some(parts.join(" · "))
}

fn render(name: &str, r: &Value, aurora: Option<&Aurora>) -> String {
    let t_unit = unit(r, "/daily_units/temperature_2m_max");
    let wind = unit(r, "/daily_units/wind_speed_10m_max");
    let rain_unit = unit(r, "/daily_units/precipitation_sum");
    let deg = |v: Option<&Value>| match v.and_then(Value::as_f64) {
        Some(n) => format!("{n:.0}°"),
        None => "—".into(),
    };
    let cur = |k: &str| r.pointer(&format!("/current/{k}"));
    let code_now = cur("weather_code").and_then(Value::as_i64).unwrap_or(-1);
    let day_now = cur("is_day").and_then(Value::as_i64).unwrap_or(1) == 1;
    let now_time = cur("time").and_then(Value::as_str).unwrap_or("");
    let today = now_time.split('T').next().unwrap_or("");

    let mut s = String::with_capacity(16_000);
    let name = escape(name);
    let _ = write!(
        s,
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{name} forecast</title><style>
:root{{--bg:#16232a;--card:#1d2e36;--ink:#e4ece8;--dim:#93ac9e;--line:#2c424b;--sky1:#24485a;--sky2:#16232a;color-scheme:dark}}
@media (prefers-color-scheme:light){{:root{{--bg:#eef3f1;--card:#ffffff;--ink:#1b2a30;--dim:#4f6a5f;--line:#d5e0dc;--sky1:#cfe6f2;--sky2:#eef3f1;color-scheme:light}}}}
*{{box-sizing:border-box}}
body{{margin:0;padding:1rem;font:15px/1.4 system-ui,sans-serif;background:var(--bg);color:var(--ink);font-variant-numeric:tabular-nums}}
.hero{{display:flex;align-items:center;gap:1.25rem;padding:1.25rem 1.4rem;border-radius:1rem;background:linear-gradient(160deg,var(--sky1),var(--sky2))}}
.hero .big{{width:6.5rem;height:6.5rem;flex:none;filter:drop-shadow(0 6px 12px rgb(0 0 0/.25))}}
.place{{margin:0;font:500 1.25rem Georgia,serif}}
.temp{{margin:0;font:300 3.6rem/1 system-ui,sans-serif;letter-spacing:-.02em}}
.cond{{margin:.2rem 0 0;font-size:1.05rem}}
.facts{{margin:.35rem 0 0;color:var(--dim);font-size:.85rem}}
h2{{font:500 1.05rem Georgia,serif;margin:1.5rem 0 .6rem;color:var(--ink)}}
.hours{{display:flex;gap:.5rem;overflow-x:auto;padding-bottom:.4rem}}
.h{{flex:none;width:4.4rem;padding:.6rem .3rem;border-radius:.75rem;background:var(--card);text-align:center}}
.h .when{{display:block;color:var(--dim);font-size:.75rem}}
.h svg{{display:block;width:2.4rem;height:2.4rem;margin:.25rem auto}}
.h b{{display:block;font-size:1.05rem}}
.h .wet{{display:block;color:#4aa3ea;font-size:.75rem;min-height:1em}}
.days{{background:var(--card);border-radius:1rem;padding:.25rem .9rem}}
.d{{display:grid;grid-template-columns:3.4rem 2.4rem 2.8rem 2.6rem 1fr 2.6rem;align-items:center;gap:.5rem;padding:.55rem 0;border-top:1px solid var(--line)}}
.d:first-child{{border-top:0}}
.d .name{{font-weight:600}}.d svg{{width:2.2rem;height:2.2rem}}
.d .wet{{color:#4aa3ea;font-size:.8rem}}.d .lo{{color:var(--dim);text-align:right}}.d .hi{{font-weight:600}}
.bar{{position:relative;height:.4rem;border-radius:1rem;background:var(--line)}}
.bar span{{position:absolute;top:0;bottom:0;border-radius:1rem;background:linear-gradient(90deg,#5aa9e6,#9fd27a,#f6b73c,#ef7d4f)}}
.d .more{{grid-column:2/-1;color:var(--dim);font-size:.75rem;margin-top:-.3rem}}
.credit{{color:var(--dim);font-size:.75rem;margin-top:1.25rem}}
.aurora{{background:linear-gradient(160deg,#12313a,#1b1f3a);color:#e4ece8;border-radius:1rem;padding:1rem 1.2rem}}
.aurora .facts{{color:#a9c1bb}}
.ahead{{display:flex;align-items:center;gap:1rem}}.big2{{width:4rem;height:4rem;flex:none}}
.anow{{margin:0;font-size:1.05rem}}.anow b{{font-size:1.6rem;font-weight:500}}
.kp{{position:relative;display:flex;align-items:flex-end;gap:2px;height:5.5rem;margin:1rem 0 1.4rem;border-bottom:1px solid #2c424b}}
.k{{position:relative;flex:1;height:100%;display:flex;align-items:flex-end}}
.kv{{display:block;width:100%;border-radius:2px 2px 0 0}}
.kl{{position:absolute;top:100%;left:0;font-size:.6rem;color:#a9c1bb;padding-top:2px;white-space:nowrap}}
.need{{position:absolute;left:0;right:0;border-top:1px dashed #f2c94c;opacity:.7}}
@media (prefers-color-scheme:light){{.h svg,.d svg{{filter:drop-shadow(0 1px 1.5px rgb(0 0 0/.3))}}}}
@media (max-width:30rem){{.temp{{font-size:3rem}}.hero .big{{width:5rem;height:5rem}}.d{{grid-template-columns:3rem 2rem 2.4rem 2.2rem 1fr 2.2rem;gap:.35rem}}}}
</style></head><body>"#
    );
    s.push_str(ICONS);

    // Now.
    let sky_now = sky(code_now);
    let _ = write!(
        s,
        r#"<header class="hero">{}<div><h1 class="place">{name}</h1><p class="temp">{}</p>
<p class="cond">{sky_now} · feels {}</p>
<p class="facts">Wind {} {wind}, gusts {} · humidity {}%</p></div></header>"#,
        icon_svg(code_now, day_now, "big", sky_now),
        deg(cur("temperature_2m")),
        deg(cur("apparent_temperature")),
        num(cur("wind_speed_10m")),
        num(cur("wind_gusts_10m")),
        num(cur("relative_humidity_2m")),
    );

    // Next 24 hours, every 2.
    s.push_str(r#"<h2>Next 24 hours</h2><div class="hours">"#);
    let hours = arr(r, "/hourly/time");
    let h = |k: &str, i: usize| arr(r, &format!("/hourly/{k}")).get(i);
    let start = hours
        .iter()
        .position(|t| {
            t.as_str()
                .is_some_and(|t| t >= &now_time[..now_time.len().min(13)])
        })
        .unwrap_or(0);
    for (n, i) in (start..hours.len().min(start + 26)).step_by(2).enumerate() {
        let time = hours[i].as_str().unwrap_or("");
        let code = h("weather_code", i).and_then(Value::as_i64).unwrap_or(-1);
        let day = h("is_day", i).and_then(Value::as_i64).unwrap_or(1) == 1;
        let wet = h("precipitation_probability", i)
            .and_then(Value::as_f64)
            .filter(|p| *p >= 10.0)
            .map(|p| format!("{p:.0}%"))
            .unwrap_or_default();
        let when = if n == 0 { "Now" } else { clock(time) };
        let _ = write!(
            s,
            r#"<div class="h"><span class="when">{when}</span>{}<b>{}</b><span class="wet">{wet}</span></div>"#,
            icon_svg(code, day, "", sky(code)),
            deg(h("temperature_2m", i)),
        );
    }
    s.push_str("</div>");

    // Seven days, with each day's range on the week's scale.
    s.push_str(r#"<h2>7 days</h2><div class="days">"#);
    let dates = arr(r, "/daily/time");
    let d = |k: &str, i: usize| arr(r, &format!("/daily/{k}")).get(i);
    let f = |k: &str, i: usize| d(k, i).and_then(Value::as_f64);
    let lows: Vec<f64> = (0..dates.len())
        .filter_map(|i| f("temperature_2m_min", i))
        .collect();
    let highs: Vec<f64> = (0..dates.len())
        .filter_map(|i| f("temperature_2m_max", i))
        .collect();
    let week_lo = lows.iter().copied().fold(f64::INFINITY, f64::min);
    let week_hi = highs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = (week_hi - week_lo).max(1.0);
    for (i, date) in dates.iter().enumerate() {
        let date = date.as_str().unwrap_or("");
        let code = d("weather_code", i).and_then(Value::as_i64).unwrap_or(-1);
        let label = if date == today {
            "Today".to_owned()
        } else {
            day(date)
        };
        let (lo, hi) = (f("temperature_2m_min", i), f("temperature_2m_max", i));
        let bar = match (lo, hi) {
            (Some(lo), Some(hi)) if week_lo.is_finite() => format!(
                r#"<span style="left:{:.0}%;width:{:.0}%"></span>"#,
                (lo - week_lo) / span * 100.0,
                ((hi - lo) / span * 100.0).max(4.0)
            ),
            _ => String::new(),
        };
        let wet = f("precipitation_probability_max", i)
            .filter(|p| *p >= 10.0)
            .map(|p| format!("{p:.0}%"))
            .unwrap_or_default();
        let _ = write!(
            s,
            r#"<div class="d"><span class="name">{label}</span>{}<span class="wet">{wet}</span><span class="lo">{}</span><span class="bar">{bar}</span><span class="hi">{}</span>
<span class="more">{} · {} {rain_unit} · wind {}/{} {wind} · sun {}–{} · UV {}</span></div>"#,
            icon_svg(code, true, "", sky(code)),
            deg(d("temperature_2m_min", i)),
            deg(d("temperature_2m_max", i)),
            sky(code),
            num(d("precipitation_sum", i)),
            num(d("wind_speed_10m_max", i)),
            num(d("wind_gusts_10m_max", i)),
            clock(d("sunrise", i).and_then(Value::as_str).unwrap_or("")),
            clock(d("sunset", i).and_then(Value::as_str).unwrap_or("")),
            num(d("uv_index_max", i)),
        );
    }
    s.push_str("</div>");
    if let Some(a) = aurora {
        let offset = r
            .get("utc_offset_seconds")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        s.push_str(&render_aurora(a, offset));
    }
    let _ = writeln!(
        s,
        r#"<p class="credit">Temperatures in {}. Made {} local time. Weather data by Open-Meteo.com (CC BY 4.0).</p></body></html>"#,
        escape(t_unit),
        escape(&now_time.replace('T', " "))
    );
    s
}

// ---- aurora (NOAA SWPC open data) -----------------------------------------

const SWPC: &str = "https://services.swpc.noaa.gov";

/// The aurora outlook for one place.
#[derive(Debug, Clone, Default, PartialEq)]
struct Aurora {
    /// OVATION chance of aurora overhead now, percent.
    here: Option<u32>,
    /// Best chance up to 10° poleward: low in the northern (or southern) sky.
    horizon: Option<u32>,
    /// When OVATION's forecast is for, as NOAA writes it.
    valid: String,
    /// Kp per 3 hours from now on: (unix time, Kp).
    kp: Vec<(i64, f64)>,
    /// Kp at which aurora usually reaches this place; `None` if only in
    /// extreme storms.
    need: Option<u8>,
    /// `north` or `south`.
    pole: &'static str,
}

impl Forecast {
    async fn aurora(&self, lat: f64, lon: f64) -> Result<Aurora> {
        let ovation = http::json(
            self.http
                .get(format!("{}/json/ovation_aurora_latest.json", self.swpc)),
        )
        .await
        .context("NOAA aurora outlook")?;
        let kp = http::json(self.http.get(format!(
            "{}/products/noaa-planetary-k-index-forecast.json",
            self.swpc
        )))
        .await
        .context("NOAA Kp forecast")?;
        Ok(aurora_from(
            &ovation,
            &kp,
            lat,
            lon,
            jiff::Timestamp::now().as_second(),
        ))
    }
}

fn aurora_from(ovation: &Value, kp: &Value, lat: f64, lon: f64, now: i64) -> Aurora {
    let gx = ((lon.round() as i64 % 360) + 360) % 360;
    let gy = lat.round() as i64;
    let north = lat >= 0.0;
    let mut here = None;
    let mut horizon: Option<u32> = None;
    for c in arr(ovation, "/coordinates") {
        let (Some(x), Some(y), Some(v)) = (
            c.get(0).and_then(Value::as_i64),
            c.get(1).and_then(Value::as_i64),
            c.get(2).and_then(Value::as_f64),
        ) else {
            continue;
        };
        if x != gx {
            continue;
        }
        let v = v.clamp(0.0, 100.0) as u32;
        if y == gy {
            here = Some(v);
        }
        let ahead = if north { y - gy } else { gy - y };
        if (1..=10).contains(&ahead) {
            horizon = Some(horizon.map_or(v, |h| h.max(v)));
        }
    }
    let rows = kp.as_array().map_or(&[][..], Vec::as_slice);
    let mut series: Vec<(i64, f64)> = rows
        .iter()
        .filter_map(|r| {
            // Newer feeds: objects; older: arrays after a header row.
            let (time, value) = match r {
                Value::Object(_) => (
                    r.get("time_tag").and_then(Value::as_str)?,
                    r.get("kp")
                        .and_then(|k| k.as_f64().or_else(|| k.as_str()?.parse().ok()))?,
                ),
                Value::Array(a) => (
                    a.first().and_then(Value::as_str)?,
                    a.get(1)
                        .and_then(|k| k.as_f64().or_else(|| k.as_str()?.parse().ok()))?,
                ),
                _ => return None,
            };
            Some((unix_utc(time)?, value))
        })
        .filter(|(t, _)| *t + 3 * 3600 > now)
        .collect();
    series.truncate(24);
    Aurora {
        here,
        horizon,
        valid: http::str_of(ovation, "Forecast Time").unwrap_or_default(),
        kp: series,
        need: kp_needed(lat, lon),
        pole: if north { "north" } else { "south" },
    }
}

/// `2026-12-02T03:00:00` (or with a space, or `Z`) as unix seconds, UTC.
fn unix_utc(t: &str) -> Option<i64> {
    let t = t.trim_end_matches('Z').replace(' ', "T");
    let (date, time) = t.split_once('T')?;
    let mut d = date.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut c = time.split(':').map(|n| n.parse::<f64>().ok());
    let (h, mi) = (c.next()??, c.next().flatten().unwrap_or(0.0));
    Some(days_from_civil(y, m, day) * 86_400 + (h as i64) * 3600 + (mi as i64) * 60)
}

/// Days since 1970-01-01 (proleptic Gregorian). Howard Hinnant's algorithm.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Rough Kp needed to see aurora from here, from the place's geomagnetic
/// latitude (dipole pole near 80.7°N, 72.7°W) and NOAA's usual view-line
/// table. Rough on purpose: local sky and timing matter as much.
fn kp_needed(lat: f64, lon: f64) -> Option<u8> {
    let (pl, po) = (80.7_f64.to_radians(), (-72.7_f64).to_radians());
    let (la, lo) = (lat.to_radians(), lon.to_radians());
    let mlat = (la.sin() * pl.sin() + la.cos() * pl.cos() * (lo - po).cos())
        .asin()
        .to_degrees()
        .abs();
    const VIEW_LINE: [f64; 10] = [66.5, 64.5, 62.4, 60.4, 58.3, 56.3, 54.2, 52.2, 50.1, 48.1];
    VIEW_LINE
        .iter()
        .position(|edge| mlat >= *edge)
        .and_then(|kp| u8::try_from(kp).ok())
}

fn kp_colour(kp: f64) -> &'static str {
    match kp {
        k if k >= 7.0 => "#ef5f4f",
        k if k >= 6.0 => "#ef8f3f",
        k if k >= 5.0 => "#f2c94c",
        k if k >= 4.0 => "#6fd39a",
        _ => "#5f8a85",
    }
}

const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

/// The aurora panel. `offset` is the place's UTC offset in seconds.
fn render_aurora(a: &Aurora, offset: i64) -> String {
    let mut s = String::with_capacity(4_000);
    s.push_str(r#"<h2>Aurora</h2><div class="aurora"><div class="ahead">"#);
    s.push_str(r##"<svg class="big2" viewBox="0 0 64 64" aria-hidden="true"><use href="#aurora"/></svg><div>"##);
    let _ = write!(
        s,
        r#"<p class="anow"><b>{}%</b> chance overhead now</p><p class="facts">Low in the {} sky: up to {}%"#,
        a.here.unwrap_or(0),
        a.pole,
        a.horizon.unwrap_or(0)
    );
    match a.need {
        Some(k) => {
            let _ = write!(s, " · here it usually takes Kp {k}+");
        }
        None => s.push_str(" · this far from the poles it takes an extreme storm"),
    }
    s.push_str("</p></div></div>");
    if !a.kp.is_empty() {
        let line = a.need.map_or(100.0, |k| f64::from(k) / 9.0 * 100.0);
        let _ = write!(
            s,
            r#"<div class="kp"><span class="need" style="bottom:{line:.0}%"></span>"#
        );
        let mut last_day = i64::MIN;
        for (t, k) in &a.kp {
            let local = t + offset;
            let day = local.div_euclid(86_400);
            let hour = local.rem_euclid(86_400) / 3600;
            let label = if day == last_day {
                format!("{hour:02}")
            } else {
                last_day = day;
                WEEKDAYS[usize::try_from(day.rem_euclid(7)).unwrap_or(0)].to_owned()
            };
            let _ = write!(
                s,
                r#"<div class="k" title="Kp {k:.1} at {hour:02}:00"><span class="kv" style="height:{:.0}%;background:{}"></span><span class="kl">{label}</span></div>"#,
                (k / 9.0 * 100.0).clamp(3.0, 100.0),
                kp_colour(*k)
            );
        }
        s.push_str("</div>");
        let peak = a.kp.iter().map(|(_, k)| *k).fold(0.0_f64, f64::max);
        let _ = write!(
            s,
            r#"<p class="facts">Kp for the next 3 days, local time (peak {peak:.1}). Green 4+, yellow 5+ (minor storm), orange 6+, red 7+. Dashed: what it takes here.</p>"#
        );
    }
    let _ = write!(
        s,
        r#"<p class="facts">NOAA Space Weather Prediction Center, outlook for {}.</p></div>"#,
        escape(&a.valid.replace('T', " ").replace('Z', " UTC"))
    );
    s
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::extract::Query;
    use axum::routing::get;
    use seepd_core::module::Degrees;
    use serde_json::json;

    use super::*;

    fn reply() -> Value {
        json!({
            "current": {"time": "2026-12-02T14:00", "temperature_2m": 4.2, "apparent_temperature": 1.0,
                        "weather_code": 3, "wind_speed_10m": 12.0, "wind_gusts_10m": 30.0},
            "daily_units": {"temperature_2m_max": "°C", "precipitation_sum": "mm", "wind_speed_10m_max": "km/h"},
            "daily": {"time": ["2026-12-02", "2026-12-03"], "weather_code": [3, 61],
                      "temperature_2m_max": [6.1, 8.0], "temperature_2m_min": [-2.0, 1.5],
                      "precipitation_sum": [0.0, 4.2], "precipitation_probability_max": [5, 80],
                      "wind_speed_10m_max": [14.0, 25.0], "wind_gusts_10m_max": [30.0, 55.0],
                      "sunrise": ["2026-12-02T07:20", "2026-12-03T07:21"],
                      "sunset": ["2026-12-02T16:58", "2026-12-03T16:58"], "uv_index_max": [2.1, 1.0]},
            "hourly": {"time": ["2026-12-02T13:00", "2026-12-02T14:00", "2026-12-02T15:00"],
                       "temperature_2m": [4.0, 4.2, 4.5], "precipitation_probability": [0, 5, 10],
                       "weather_code": [3, 3, 61], "wind_speed_10m": [10.0, 12.0, 13.0]}
        })
    }

    #[tokio::test]
    async fn makes_a_small_forecast_page() {
        let app = Router::new()
            .route(
                "/v1/forecast",
                get(|Query(q): Query<Vec<(String, String)>>| async move {
                    assert!(q.iter().any(|(k, v)| k == "latitude" && v == "38.57"));
                    assert!(
                        q.iter()
                            .any(|(k, v)| k == "temperature_unit" && v == "fahrenheit")
                    );
                    axum::Json(reply())
                }),
            )
            .route(
                "/json/ovation_aurora_latest.json",
                get(|| async {
                    // -109.55 rounds to 250°E; 38.57 to 39°N.
                    axum::Json(json!({"Forecast Time": "2026-12-02T06:33:00Z",
                    "coordinates": [[250, 39, 7], [250, 45, 30], [251, 39, 99], [250, 60, 80]]}))
                }),
            )
            .route(
                "/products/noaa-planetary-k-index-forecast.json",
                get(|| async {
                    axum::Json(json!([
                        {"time_tag": "2001-01-01T00:00:00", "kp": 9.0, "observed": "observed"},
                        {"time_tag": "2099-01-01T00:00:00", "kp": 5.33, "observed": "predicted"},
                        {"time_tag": "2099-01-01T03:00:00", "kp": 2.0, "observed": "predicted"}
                    ]))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let m = Forecast::new(&ForecastModule {
            name: "weather".into(),
            places: vec![Place {
                name: "Moab <UT>".into(),
                lat: Degrees(38.57),
                lon: Degrees(-109.55),
            }],
            refresh: seepd_core::HumanDuration(std::time::Duration::from_secs(3600)),
            units: Units::Imperial,
            api: Some(format!("http://{addr}")),
            aurora: true,
            aurora_api: Some(format!("http://{addr}")),
        })
        .unwrap();
        let places = m.list(None, 10).await.unwrap();
        assert_eq!(places[0].id, "Moab <UT>");
        let dir = tempfile::tempdir().unwrap();
        let got = m.fetch("Moab <UT>", dir.path()).await.unwrap();
        let page = std::fs::read_to_string(&got.path).unwrap();
        assert!(page.contains("Moab &lt;UT&gt;"), "names are escaped");
        assert!(!page.contains("<script"), "no scripts");
        assert!(page.contains("Light rain"));
        assert!(page.contains("Thu 3"), "weekday names");
        assert!(page.len() < 20_000, "{} bytes", page.len());
        assert_eq!(got.meta.collection.as_deref(), Some("forecasts"));
        assert_eq!(got.meta.series.as_deref(), Some("Moab <UT>"));
        assert_eq!(got.meta.date.as_deref(), Some("2026-12-02"));
        assert_eq!(
            got.meta.summary.as_deref(),
            Some("4° Overcast · feels 1° · today -2° to 6°")
        );
        assert!(page.contains("<b>7%</b> chance overhead"), "aurora here");
        assert!(page.contains("up to 30%"), "best within 10° north, not 60°");
        assert!(page.contains("Kp 5.3"), "only future Kp");
        assert!(!page.contains("Kp 9.0"));
        assert!(m.fetch("Nowhere", dir.path()).await.is_err());
        assert!(m.fetch("91,0", dir.path()).await.is_err());
    }
}

#[cfg(test)]
mod aurora_tests {
    use super::*;

    #[test]
    fn dates_and_view_lines() {
        assert_eq!(unix_utc("1970-01-01T00:00:00"), Some(0));
        assert_eq!(unix_utc("2026-12-02 03:00:00"), Some(1_796_180_400));
        assert_eq!(unix_utc("2000-03-01T12:30:00Z"), Some(951_913_800));
        assert_eq!(unix_utc("nonsense"), None);
        // Central Alberta (geomagnetic 58°) at about Kp 5; Hermosillo never.
        assert_eq!(kp_needed(51.66, -114.13), Some(5));
        assert_eq!(kp_needed(29.07, -110.96), None);
        assert_eq!(
            kp_needed(69.6, 18.9),
            Some(0),
            "Tromsø sees it on quiet nights"
        );
    }
}
