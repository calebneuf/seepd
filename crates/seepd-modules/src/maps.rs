//! `maps`: offline map regions. The hub cuts a rectangle out of the daily
//! Protomaps build of OpenStreetMap (ODbL) with the `pmtiles` program,
//! which fetches only the tiles inside it, and the edge page shows the
//! result as a map that needs no internet.
//!
//! Browse: the configured regions. Fetch one by name, or any rectangle as
//! `bbox:west,south,east,north[,maxzoom]`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::Client;
use seepd_core::ItemMeta;
use seepd_core::api::Entry;
use seepd_core::module::{MapsModule, Region};
use serde_json::Value;

use crate::{Fetched, http};

const BUILDS: &str = "https://build-metadata.protomaps.dev/builds.json";
const BUILD_BASE: &str = "https://build.protomaps.com/";
const MAX_ZOOM: u8 = 15;

#[derive(Debug)]
pub struct Maps {
    http: Client,
    regions: Vec<Region>,
    pmtiles: PathBuf,
    source: Option<String>,
    builds: String,
    timeout: Duration,
}

/// A rectangle and zoom to cut.
#[derive(Debug, Clone, PartialEq)]
struct Cut {
    name: String,
    bbox: [f64; 4],
    maxzoom: u8,
}

impl Maps {
    pub fn new(cfg: &MapsModule) -> Result<Self> {
        for r in &cfg.regions {
            check(&r.bbox.map(|d| d.0), r.maxzoom)
                .with_context(|| format!("region {:?}", r.name))?;
        }
        Ok(Self {
            http: http::client()?,
            regions: cfg.regions.clone(),
            pmtiles: cfg.pmtiles.clone(),
            source: cfg.source.clone(),
            builds: BUILDS.to_owned(),
            timeout: cfg.timeout.0,
        })
    }

    pub async fn list(&self, query: Option<&str>, _limit: usize) -> Result<Vec<Entry>> {
        Ok(self
            .regions
            .iter()
            .filter(|r| crate::matches(query, &[Some(&r.name)]))
            .map(|r| Entry {
                id: r.name.clone(),
                title: format!("{} map", r.name),
                kind: "map".into(),
                group: Some(format!("detail to zoom {}", r.maxzoom)),
                size: None,
                date: None,
                duration_secs: None,
            })
            .collect())
    }

    fn cut(&self, id: &str) -> Result<Cut> {
        if let Some(r) = self.regions.iter().find(|r| r.name == id) {
            return Ok(Cut {
                name: r.name.clone(),
                bbox: r.bbox.map(|d| d.0),
                maxzoom: r.maxzoom,
            });
        }
        let spec = id
            .strip_prefix("bbox:")
            .with_context(|| format!("no region {id:?}; use a configured name or bbox:w,s,e,n"))?;
        let nums: Vec<f64> = spec
            .split(',')
            .map(|n| n.trim().parse::<f64>())
            .collect::<Result<_, _>>()
            .context("bbox needs numbers: west,south,east,north[,maxzoom]")?;
        let (bbox, maxzoom) = match nums.as_slice() {
            [w, s, e, n] => ([*w, *s, *e, *n], 13),
            [w, s, e, n, z] => ([*w, *s, *e, *n], z.clamp(0.0, 255.0) as u8),
            _ => bail!("bbox needs four or five numbers: west,south,east,north[,maxzoom]"),
        };
        check(&bbox, maxzoom)?;
        Ok(Cut {
            name: format!(
                "{:.2},{:.2},{:.2},{:.2}",
                bbox[0], bbox[1], bbox[2], bbox[3]
            ),
            bbox,
            maxzoom,
        })
    }

    /// The archive to cut from: configured, or the newest daily build.
    async fn source(&self) -> Result<String> {
        if let Some(s) = &self.source {
            return Ok(s.clone());
        }
        let builds = http::json(self.http.get(&self.builds))
            .await
            .context("finding the newest map build")?;
        let key = builds
            .as_array()
            .and_then(|b| b.last())
            .and_then(|b| b.get("key"))
            .and_then(Value::as_str)
            .context("the map build list is empty")?;
        Ok(format!("{BUILD_BASE}{key}"))
    }

    pub async fn fetch(&self, id: &str, dir: &Path) -> Result<Fetched> {
        let cut = self.cut(id)?;
        let source = self.source().await?;
        let out = dir.join(format!("{}.pmtiles", crate::safe_file_name(&cut.name)));
        let [w, s, e, n] = cut.bbox;
        let child = tokio::process::Command::new(&self.pmtiles)
            .arg("extract")
            .arg(&source)
            .arg(&out)
            .arg(format!("--bbox={w},{s},{e},{n}"))
            .arg(format!("--maxzoom={}", cut.maxzoom))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let child = match child {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
                "`{}` not found: install go-pmtiles on the hub or set `pmtiles` on the module",
                self.pmtiles.display()
            ),
            Err(e) => return Err(e).context("starting pmtiles"),
        };
        let output = tokio::time::timeout(self.timeout, child.wait_with_output())
            .await
            .map_err(|_| anyhow::anyhow!("map extract took longer than {:?}", self.timeout))??;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            let tail: Vec<&str> = err.lines().rev().take(4).collect();
            bail!(
                "pmtiles failed ({}): {}",
                output.status,
                tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
            );
        }
        if !tokio::fs::metadata(&out).await.is_ok_and(|m| m.len() > 0) {
            bail!("pmtiles left no map file");
        }
        let built = source
            .rsplit('/')
            .next()
            .and_then(|f| f.strip_suffix(".pmtiles"))
            .filter(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
            .map(|d| format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..]));
        Ok(Fetched {
            path: out,
            parts: Vec::new(),
            title: format!("{} map", cut.name),
            kind: Some("map".into()),
            owned: true,
            meta: ItemMeta {
                collection: Some("maps".into()),
                name: Some(format!("{} map", cut.name)),
                date: built,
                ..ItemMeta::default()
            }
            .with_summary(Some(&format!(
                "OpenStreetMap data (ODbL) via Protomaps, detail to zoom {}. \
                 West {w}, south {s}, east {e}, north {n}.",
                cut.maxzoom
            ))),
            cover: None,
        })
    }
}

fn check(bbox: &[f64; 4], maxzoom: u8) -> Result<()> {
    let [w, s, e, n] = *bbox;
    if !(-180.0..=180.0).contains(&w)
        || !(-180.0..=180.0).contains(&e)
        || !(-90.0..=90.0).contains(&s)
        || !(-90.0..=90.0).contains(&n)
        || w >= e
        || s >= n
    {
        bail!("bbox must be west,south,east,north in degrees with west < east, south < north");
    }
    if maxzoom > MAX_ZOOM {
        bail!("maxzoom {maxzoom} is above {MAX_ZOOM}, the most the map build has");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::routing::get;
    use seepd_core::module::Degrees;
    use serde_json::json;

    use super::*;

    fn module(pmtiles: &str) -> Maps {
        Maps::new(&MapsModule {
            name: "maps".into(),
            regions: vec![Region {
                name: "Utah".into(),
                bbox: [
                    Degrees(-114.05),
                    Degrees(37.0),
                    Degrees(-109.04),
                    Degrees(42.0),
                ],
                maxzoom: 12,
            }],
            pmtiles: pmtiles.into(),
            source: None,
            timeout: seepd_core::HumanDuration(Duration::from_secs(60)),
        })
        .unwrap()
    }

    #[tokio::test]
    async fn regions_bboxes_and_newest_build() {
        let app = Router::new().route(
            "/builds.json",
            get(|| async {
                axum::Json(json!([{"key": "20261130.pmtiles"}, {"key": "20261201.pmtiles"}]))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });

        let mut m = module("seepd-test-no-such-pmtiles");
        m.builds = format!("http://{addr}/builds.json");
        let list = m.list(None, 10).await.unwrap();
        assert_eq!(list[0].title, "Utah map");
        assert_eq!(m.cut("Utah").unwrap().maxzoom, 12);
        let cut = m.cut("bbox:-110,38,-109,39,14").unwrap();
        assert_eq!((cut.bbox, cut.maxzoom), ([-110.0, 38.0, -109.0, 39.0], 14));
        assert!(
            m.cut("bbox:-109,38,-110,39").is_err(),
            "west must be < east"
        );
        assert!(m.cut("bbox:-110,38,-109,39,16").is_err(), "zoom too deep");
        assert!(m.cut("Mars").is_err());
        assert_eq!(
            m.source().await.unwrap(),
            "https://build.protomaps.com/20261201.pmtiles"
        );
        let dir = tempfile::tempdir().unwrap();
        let err = m.fetch("Utah", dir.path()).await.unwrap_err();
        assert!(format!("{err:#}").contains("not found"), "{err:#}");
    }
}
