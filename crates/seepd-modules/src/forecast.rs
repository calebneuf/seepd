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
                "temperature_2m,apparent_temperature,weather_code,wind_speed_10m,wind_gusts_10m"
                    .to_owned(),
            ),
            (
                "hourly",
                "temperature_2m,precipitation_probability,weather_code,wind_speed_10m".to_owned(),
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
        let page = render(&name, &reply);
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
            },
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

fn render(name: &str, r: &Value) -> String {
    let t = unit(r, "/daily_units/temperature_2m_max");
    let rain = unit(r, "/daily_units/precipitation_sum");
    let wind = unit(r, "/daily_units/wind_speed_10m_max");
    let mut s = String::with_capacity(12_000);
    let name = escape(name);
    let _ = write!(
        s,
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{name} forecast</title><style>
body{{margin:0;padding:1rem;font:15px/1.45 system-ui,sans-serif;background:#16232a;color:#e4ece8}}
@media (prefers-color-scheme:light){{body{{background:#eef3f1;color:#1b2a30}}td,th{{border-color:#c9d6d1}}}}
h1{{font:500 1.6rem Georgia,serif;margin:0}}h2{{font:500 1.15rem Georgia,serif;margin:1.5rem 0 .5rem}}
.now{{font-size:1.1rem;margin:.4rem 0 0}}.sub{{opacity:.7;font-size:.85rem}}
table{{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}}
td,th{{padding:.35rem .5rem;border-top:1px solid #2c424b;text-align:left;white-space:nowrap}}
th{{font-weight:600;opacity:.75;font-size:.8rem}}.wrap{{overflow-x:auto}}
</style></head><body><h1>{name}</h1>"#
    );
    let cur = |k: &str| r.pointer(&format!("/current/{k}"));
    let _ = write!(
        s,
        r#"<p class="now">Now: {} {t}, {} (feels {} {t}) · wind {} {wind}, gusts {} {wind}</p>"#,
        num(cur("temperature_2m")),
        sky(cur("weather_code").and_then(Value::as_i64).unwrap_or(-1)),
        num(cur("apparent_temperature")),
        num(cur("wind_speed_10m")),
        num(cur("wind_gusts_10m")),
    );
    let _ = write!(
        s,
        r#"<p class="sub">Forecast made {} local time · Open-Meteo.com (CC BY 4.0)</p>"#,
        escape(cur("time").and_then(Value::as_str).unwrap_or("")).replace('T', " ")
    );

    s.push_str(
        r#"<h2>Next 7 days</h2><div class="wrap"><table><tr><th>Day</th><th>Sky</th>
<th>High / low</th><th>Rain</th><th>Wind / gusts</th><th>Sun</th><th>UV</th></tr>"#,
    );
    let dates = arr(r, "/daily/time");
    let d = |k: &str, i: usize| arr(r, &format!("/daily/{k}")).get(i);
    for (i, date) in dates.iter().enumerate() {
        let _ = write!(
            s,
            "<tr><td>{}</td><td>{}</td><td>{} / {} {t}</td><td>{} {rain}, {}%</td>\
             <td>{} / {} {wind}</td><td>{}–{}</td><td>{}</td></tr>",
            day(date.as_str().unwrap_or("")),
            sky(d("weather_code", i).and_then(Value::as_i64).unwrap_or(-1)),
            num(d("temperature_2m_max", i)),
            num(d("temperature_2m_min", i)),
            num(d("precipitation_sum", i)),
            num(d("precipitation_probability_max", i)),
            num(d("wind_speed_10m_max", i)),
            num(d("wind_gusts_10m_max", i)),
            clock(d("sunrise", i).and_then(Value::as_str).unwrap_or("")),
            clock(d("sunset", i).and_then(Value::as_str).unwrap_or("")),
            num(d("uv_index_max", i)),
        );
    }
    s.push_str("</table></div>");

    s.push_str(
        r#"<h2>Next 48 hours</h2><div class="wrap"><table><tr><th>Time</th><th>Sky</th>
<th>Temp</th><th>Rain chance</th><th>Wind</th></tr>"#,
    );
    let now = cur("time").and_then(Value::as_str).unwrap_or("");
    let hours = arr(r, "/hourly/time");
    let h = |k: &str, i: usize| arr(r, &format!("/hourly/{k}")).get(i);
    let start = hours
        .iter()
        .position(|t| t.as_str().is_some_and(|t| t >= &now[..now.len().min(13)]))
        .unwrap_or(0);
    for i in (start..hours.len().min(start + 48)).step_by(3) {
        let time = hours[i].as_str().unwrap_or("");
        let date = time.split('T').next().unwrap_or("");
        let _ = write!(
            s,
            "<tr><td>{} {}</td><td>{}</td><td>{} {t}</td><td>{}%</td><td>{} {wind}</td></tr>",
            day(date),
            clock(time),
            sky(h("weather_code", i).and_then(Value::as_i64).unwrap_or(-1)),
            num(h("temperature_2m", i)),
            num(h("precipitation_probability", i)),
            num(h("wind_speed_10m", i)),
        );
    }
    s.push_str("</table></div></body></html>\n");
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
        let app = Router::new().route(
            "/v1/forecast",
            get(|Query(q): Query<Vec<(String, String)>>| async move {
                assert!(q.iter().any(|(k, v)| k == "latitude" && v == "38.57"));
                assert!(
                    q.iter()
                        .any(|(k, v)| k == "temperature_unit" && v == "fahrenheit")
                );
                axum::Json(reply())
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
        assert!(m.fetch("Nowhere", dir.path()).await.is_err());
        assert!(m.fetch("91,0", dir.path()).await.is_err());
    }
}
