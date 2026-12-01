//! Client for the running hub's local API.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;

use anyhow::{Context, Result, bail};
use reqwest::Response;
use seepd_core::TaskSpec;
use seepd_core::api::{ApiError, Entry, HubStatus, ModuleInfo, PairCode, TaskCreated, TaskInfo};
use serde::de::DeserializeOwned;

pub struct HubClient {
    http: reqwest::Client,
    base: String,
}

impl HubClient {
    /// `listen` is the hub's configured API address; a wildcard address is
    /// reached through loopback.
    pub fn new(mut listen: SocketAddr) -> Result<Self> {
        if listen.ip().is_unspecified() {
            listen.set_ip(match listen {
                SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
                SocketAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
            });
        }
        Ok(Self {
            http: reqwest::Client::builder().build()?,
            base: format!("http://{listen}"),
        })
    }

    pub async fn status(&self) -> Result<HubStatus> {
        let resp = self.http.get(self.url("/api/status")).send().await;
        parse(self.check(resp)?).await
    }

    pub async fn pair(&self) -> Result<PairCode> {
        let resp = self.http.post(self.url("/api/pair")).send().await;
        parse(self.check(resp)?).await
    }

    pub async fn add_file(&self, path: &Path) -> Result<TaskCreated> {
        let spec = TaskSpec {
            module: "file".to_owned(),
            args: vec![path.display().to_string()],
            profile: None,
            priority: Default::default(),
            budget: None,
        };
        let resp = self
            .http
            .post(self.url("/api/tasks"))
            .json(&spec)
            .send()
            .await;
        parse(self.check(resp)?).await
    }

    pub async fn add(
        &self,
        module: &str,
        items: Vec<String>,
        profile: Option<String>,
    ) -> Result<TaskCreated> {
        let spec = TaskSpec {
            module: module.to_owned(),
            args: items,
            profile,
            priority: Default::default(),
            budget: None,
        };
        let resp = self
            .http
            .post(self.url("/api/tasks"))
            .json(&spec)
            .send()
            .await;
        parse(self.check(resp)?).await
    }

    pub async fn modules(&self) -> Result<Vec<ModuleInfo>> {
        let resp = self.http.get(self.url("/api/modules")).send().await;
        parse(self.check(resp)?).await
    }

    pub async fn browse(
        &self,
        module: &str,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Entry>> {
        let mut url = reqwest::Url::parse(&self.url("/api/modules"))?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("bad hub URL"))?
            .push(module)
            .push("items");
        url.query_pairs_mut()
            .append_pair("limit", &limit.to_string());
        if let Some(q) = query {
            url.query_pairs_mut().append_pair("q", q);
        }
        // Service modules may page through a slow server.
        let resp = self
            .http
            .get(url)
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await;
        parse(self.check(resp)?).await
    }

    pub async fn tasks(&self, limit: u32) -> Result<Vec<TaskInfo>> {
        let resp = self
            .http
            .get(self.url(&format!("/api/tasks?limit={limit}")))
            .send()
            .await;
        parse(self.check(resp)?).await
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn check(&self, resp: reqwest::Result<Response>) -> Result<Response> {
        resp.with_context(|| {
            format!(
                "cannot reach the hub at {} (is `seepd hub` running?)",
                self.base
            )
        })
    }
}

async fn parse<T: DeserializeOwned>(resp: Response) -> Result<T> {
    if resp.status().is_success() {
        return resp.json().await.context("decoding hub reply");
    }
    let status = resp.status();
    match resp.json::<ApiError>().await {
        Ok(err) => bail!("hub: {}", err.error),
        Err(_) => bail!("hub returned HTTP {status}"),
    }
}
