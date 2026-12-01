//! Login for the edge page.
//!
//! One owner, one password. Until a password is set the page stays open
//! (the old behavior), with a prompt to set one. Once set:
//!
//! - The password is stored as an Argon2id hash in the edge database.
//! - A login gets a session cookie: an expiry time plus a BLAKE3 MAC of it
//!   under a random key that also lives in the database. Nothing is kept in
//!   memory, so sessions survive restarts and power cuts. Changing or
//!   clearing the password replaces the key, which logs every device out.
//! - The cookie is `HttpOnly` and `SameSite=Strict`; POSTs from another
//!   origin are refused as well.
//! - Repeated wrong passwords lock the login form for a few minutes.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::http::HeaderMap;
use axum::http::header;
use seepd_core::Config;

/// Session cookie name.
pub const COOKIE: &str = "seepd_session";
/// How long a login lasts.
pub const SESSION: Duration = Duration::from_secs(30 * 24 * 3600);
/// Shortest password accepted.
pub const MIN_LEN: usize = 8;

const KEY_HASH: &str = "password";
const KEY_SESSION: &str = "session_key";

const MAX_FAILURES: u32 = 10;
const LOCKOUT: Duration = Duration::from_secs(5 * 60);

/// The stored login secrets, read fresh for each request.
#[derive(Clone)]
pub struct Secrets {
    hash: String,
    session_key: [u8; 32],
}

/// Whether a password is set, and its secrets if so.
pub fn load(config: &Config) -> Result<Option<Secrets>> {
    let Some(hash) = seepd_edge::ui_setting(config, KEY_HASH)? else {
        return Ok(None);
    };
    let key = seepd_edge::ui_setting(config, KEY_SESSION)?
        .context("password is set but the session key is missing; set the password again")?;
    let session_key = *blake3::Hash::from_hex(key.as_bytes())
        .context("bad session key in database")?
        .as_bytes();
    Ok(Some(Secrets { hash, session_key }))
}

/// Sets (or changes) the page password. Logs out every existing session.
pub fn set_password(config: &Config, password: &str) -> Result<()> {
    if password.chars().count() < MIN_LEN {
        bail!("use at least {MIN_LEN} characters");
    }
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| anyhow::anyhow!("no system randomness: {e}"))?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| anyhow::anyhow!("{e}"))?;
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("hashing password: {e}"))?
        .to_string();
    let key = new_key()?;
    seepd_edge::set_ui_settings(
        config,
        &[(KEY_HASH, Some(&hash)), (KEY_SESSION, Some(&key))],
    )
}

/// Removes the password: the page is open to the LAN again.
pub fn clear_password(config: &Config) -> Result<()> {
    seepd_edge::set_ui_settings(config, &[(KEY_HASH, None), (KEY_SESSION, None)])
}

fn new_key() -> Result<String> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| anyhow::anyhow!("no system randomness: {e}"))?;
    Ok(blake3::Hash::from_bytes(key).to_hex().to_string())
}

impl Secrets {
    /// Checks a password. Slow on purpose (Argon2); call off the async runtime.
    pub fn verify(&self, password: &str) -> bool {
        PasswordHash::new(&self.hash).is_ok_and(|h| {
            Argon2::default()
                .verify_password(password.as_bytes(), &h)
                .is_ok()
        })
    }

    /// A fresh session token, valid for [`SESSION`].
    pub fn issue(&self) -> String {
        let expires = now_unix() + SESSION.as_secs();
        format!("{expires}.{}", self.mac(expires).to_hex())
    }

    /// Whether `token` is a session this key issued and it has not expired.
    pub fn check(&self, token: &str) -> bool {
        let Some((expires, mac)) = token.split_once('.') else {
            return false;
        };
        let (Ok(expires), Ok(mac)) = (expires.parse::<u64>(), blake3::Hash::from_hex(mac)) else {
            return false;
        };
        // blake3::Hash equality is constant-time.
        expires > now_unix() && mac == self.mac(expires)
    }

    fn mac(&self, expires: u64) -> blake3::Hash {
        blake3::keyed_hash(
            &self.session_key,
            format!("seepd-session:{expires}").as_bytes(),
        )
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The session token from a request's cookies, if any.
pub fn token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

/// `Set-Cookie` value that stores `token`.
pub fn set_cookie(token: &str) -> String {
    format!(
        "{COOKIE}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict",
        SESSION.as_secs()
    )
}

/// `Set-Cookie` value that removes the session.
pub fn clear_cookie() -> String {
    format!("{COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict")
}

/// `true` if the request came from another site: its `Origin` header names
/// a different host than the one it was sent to. Requests without `Origin`
/// (old browsers, curl) pass; the `SameSite` cookie still protects them.
pub fn cross_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let origin_host = origin.split_once("://").map_or("", |(_, rest)| rest);
    origin_host.is_empty() || !origin_host.eq_ignore_ascii_case(host)
}

/// Counts wrong passwords across all clients and locks the form after
/// [`MAX_FAILURES`] within [`LOCKOUT`].
#[derive(Default)]
pub struct Throttle(Mutex<Option<(u32, Instant)>>);

impl Throttle {
    /// `Some(wait)` if logins are locked right now.
    pub fn locked(&self) -> Option<Duration> {
        let state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (count, since) = (*state)?;
        let elapsed = since.elapsed();
        (count >= MAX_FAILURES && elapsed < LOCKOUT).then(|| LOCKOUT - elapsed)
    }

    /// Records a wrong password.
    pub fn failed(&self) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *state = match *state {
            Some((count, since)) if since.elapsed() < LOCKOUT => Some((count + 1, since)),
            _ => Some((1, Instant::now())),
        };
    }

    /// Forgets failures after a good login.
    pub fn succeeded(&self) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn password_and_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.general.data_dir = tmp.path().to_path_buf();

        assert!(load(&config).unwrap().is_none());
        assert!(set_password(&config, "short").is_err());
        set_password(&config, "correct horse").unwrap();
        let secrets = load(&config).unwrap().unwrap();
        assert!(secrets.verify("correct horse"));
        assert!(!secrets.verify("wrong horse!"));

        let token = secrets.issue();
        assert!(secrets.check(&token));
        assert!(!secrets.check("1.abc"));
        assert!(!secrets.check(&token.replace('.', ".0")));
        let expired = format!("5.{}", secrets.mac(5).to_hex());
        assert!(!secrets.check(&expired), "old sessions expire");

        set_password(&config, "another password").unwrap();
        let rotated = load(&config).unwrap().unwrap();
        assert!(
            !rotated.check(&token),
            "changing the password logs everyone out"
        );

        clear_password(&config).unwrap();
        assert!(load(&config).unwrap().is_none());
    }

    #[test]
    fn cookie_and_origin_parsing() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; seepd_session=9.ff; b=2"),
        );
        assert_eq!(token(&h), Some("9.ff"));

        h.insert(header::HOST, HeaderValue::from_static("10.0.0.5:8791"));
        assert!(!cross_origin(&h), "no Origin header");
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://10.0.0.5:8791"),
        );
        assert!(!cross_origin(&h));
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://evil.example"),
        );
        assert!(cross_origin(&h));
        h.insert(header::ORIGIN, HeaderValue::from_static("null"));
        assert!(cross_origin(&h));
    }

    #[test]
    fn throttle_locks_after_many_failures() {
        let t = Throttle::default();
        for _ in 0..MAX_FAILURES - 1 {
            t.failed();
        }
        assert!(t.locked().is_none());
        t.failed();
        assert!(t.locked().is_some());
        t.succeeded();
        assert!(t.locked().is_none());
    }
}
