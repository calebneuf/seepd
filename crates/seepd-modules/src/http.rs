//! Shared HTTP helpers for service modules.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::{Client, RequestBuilder, Response};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

/// A client for talking to services and feeds. Stalls (no bytes for 60 s)
/// fail instead of hanging a task forever.
pub fn client() -> Result<Client> {
    // reqwest is built without a crypto provider; the binary installs ring,
    // and this covers tests and other embedders.
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .user_agent(concat!("seepd/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .context("building HTTP client")
}

/// Sends `req` and fails on a non-2xx status, naming the URL.
pub async fn send(req: RequestBuilder) -> Result<Response> {
    let resp = req.send().await.context("request failed")?;
    let status = resp.status();
    if !status.is_success() {
        let url = redact(resp.url());
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            bail!("{url}: HTTP {status} (check the API key or token)");
        }
        bail!("{url}: HTTP {status}");
    }
    Ok(resp)
}

/// Sends `req` and parses the reply as JSON.
pub async fn json(req: RequestBuilder) -> Result<Value> {
    let resp = send(req).await?;
    let url = redact(resp.url());
    resp.json()
        .await
        .with_context(|| format!("{url}: reply is not JSON"))
}

/// Sends `req` and returns the body as text.
pub async fn text(req: RequestBuilder) -> Result<String> {
    Ok(send(req).await?.text().await?)
}

/// Streams the reply to a file in `dir` and returns its path. The name comes
/// from the reply (Content-Disposition, then URL), or `fallback`.
pub async fn download(req: RequestBuilder, dir: &Path, fallback: &str) -> Result<PathBuf> {
    let mut resp = send(req).await?;
    let name = resp
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(disposition_file_name)
        .or_else(|| {
            resp.url()
                .path_segments()
                .and_then(|mut s| s.next_back())
                .filter(|s| s.contains('.'))
                .map(str::to_owned)
        })
        .map(|n| safe_file_name(&n))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| safe_file_name(fallback));

    let expected = resp.content_length();
    let part = dir.join(format!("{name}.part"));
    let mut file = tokio::fs::File::create(&part)
        .await
        .with_context(|| format!("creating {}", part.display()))?;
    let mut written: u64 = 0;
    while let Some(chunk) = resp.chunk().await.context("download interrupted")? {
        file.write_all(&chunk).await?;
        written += chunk.len() as u64;
    }
    file.flush().await?;
    drop(file);
    if let Some(expected) = expected
        && expected != written
    {
        bail!("download ended early: {written} of {expected} bytes");
    }
    let path = dir.join(&name);
    tokio::fs::rename(&part, &path).await?;
    tracing::debug!(file = %path.display(), bytes = written, "downloaded");
    Ok(path)
}

/// Largest cover image kept. Covers seep with the item, so they must stay
/// small next to it.
pub const MAX_COVER: u64 = 400 * 1024;

/// Downloads a cover image into `dir/cover.<ext>`. Best effort: any problem
/// (missing, too big, not an image) is logged and gives `None`.
pub async fn cover(req: RequestBuilder, dir: &Path) -> Option<PathBuf> {
    match try_cover(req, dir).await {
        Ok(path) => path,
        Err(err) => {
            tracing::debug!("no cover: {err:#}");
            None
        }
    }
}

async fn try_cover(req: RequestBuilder, dir: &Path) -> Result<Option<PathBuf>> {
    let mut resp = send(req).await?;
    let ext = match resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
    {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/avif" => "avif",
        "image/gif" => "gif",
        _ => return Ok(None),
    };
    if resp.content_length().is_some_and(|n| n > MAX_COVER) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > MAX_COVER {
            return Ok(None);
        }
    }
    if bytes.is_empty() {
        return Ok(None);
    }
    let path = dir.join(format!("cover.{ext}"));
    tokio::fs::write(&path, &bytes).await?;
    Ok(Some(path))
}

/// URL without query string, so tokens in queries never reach logs.
fn redact(url: &reqwest::Url) -> String {
    let mut url = url.clone();
    url.set_query(None);
    url.to_string()
}

/// `attachment; filename="a b.mkv"` → `a b.mkv`.
fn disposition_file_name(value: &str) -> Option<String> {
    value.split(';').map(str::trim).find_map(|part| {
        let (key, val) = part.split_once('=')?;
        (key.trim().eq_ignore_ascii_case("filename"))
            .then(|| val.trim().trim_matches('"').to_owned())
    })
}

/// Makes `name` safe as a single file name on every OS.
pub fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    let mut out: String = cleaned.chars().take(150).collect();
    if out.is_empty() {
        out.push_str("download");
    }
    out
}

/// Short, stable ID for things that have no short ID of their own, like a
/// podcast episode's GUID. 64-bit FNV-1a, 12 hex digits.
pub fn short_id(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{:012x}", h >> 16)
}

/// Joins a base URL and a path without doubling or dropping slashes.
pub fn join(base: &str, path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_owned();
    }
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// The `data` field of an API reply, or the reply itself.
pub fn data(v: &Value) -> &Value {
    v.get("data").unwrap_or(v)
}

/// A list in an API reply: `data`, `results`, `Items`, or the root array.
pub fn list(v: &Value) -> &[Value] {
    ["data", "results", "Items"]
        .iter()
        .find_map(|k| v.get(k).and_then(Value::as_array))
        .or_else(|| v.as_array())
        .map_or(&[], Vec::as_slice)
}

/// A string field, also accepting numbers.
pub fn str_of(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        assert_eq!(
            disposition_file_name(r#"attachment; filename="My Show.mkv""#).as_deref(),
            Some("My Show.mkv")
        );
        assert_eq!(safe_file_name("../a/b:c?.mp4"), "_a_b_c_.mp4");
        assert_eq!(safe_file_name("..."), "download");
    }

    #[test]
    fn ids_and_joins() {
        assert_eq!(short_id("x").len(), 12);
        assert_eq!(short_id("x"), short_id("x"));
        assert_ne!(short_id("x"), short_id("y"));
        assert_eq!(
            join("http://h:1/", "/media/a.mp4"),
            "http://h:1/media/a.mp4"
        );
        assert_eq!(join("http://h:1", "https://cdn/x"), "https://cdn/x");
    }
}
