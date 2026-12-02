//! Built-in source modules for the seepd hub.
//!
//! A module answers two questions: "what can I fetch?" ([`Module::list`])
//! and "fetch this one" ([`Module::fetch`]). It never transforms or
//! publishes; the hub does that.
//!
//! Modules reach content three ways (see [`seepd_core::Transport`]):
//!
//! | Module | Transport | Talks to |
//! |---|---|---|
//! | `folder` | local | a folder on the hub |
//! | `podcast` | service | public RSS/Atom feeds |
//! | `plex` | service | your Plex Media Server's API |
//! | `jellyfin` | service | your Jellyfin server's API |
//! | `tubearchivist` | service | your TubeArchivist server's API (read-only) |
//! | `exec` | exec | a program you install on the hub |
//!
//! Per `docs/legal-posture.md`, built-in modules only talk to servers the
//! user runs or to open standards. Anything platform-specific plugs in
//! through `exec`, maintained outside this repository.

mod audiobookshelf;
mod exec;
mod folder;
mod forecast;
mod frigate;
mod http;
mod jellyfin;
mod maps;
mod plex;
mod podcast;
mod tubearchivist;

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
pub use http::safe_file_name;
pub use seepd_core::api::Entry;
use seepd_core::{ItemMeta, ModuleConfig, api::ModuleInfo};

/// An original fetched by a module, ready for the hub to transform or
/// publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// The file (the first part, when there are several).
    pub path: PathBuf,
    /// Further parts to join after `path`, in order (an audiobook's
    /// chapters, say). The hub joins them into one file.
    pub parts: Vec<PathBuf>,
    /// Title for the item.
    pub title: String,
    /// Item kind, when the module knows better than the file extension.
    pub kind: Option<String>,
    /// `true` when the file was downloaded into the work dir and may be
    /// deleted after publishing; `false` for files the module only points at.
    pub owned: bool,
    /// What the item is, for shelving on the edge. Empty when unknown; the
    /// hub then guesses from the title.
    pub meta: ItemMeta,
    /// A small cover image (poster or thumbnail) in the work dir, if the
    /// source has one. Best effort: never fails a fetch.
    pub cover: Option<PathBuf>,
}

/// A ready-to-use module built from its config.
#[derive(Debug)]
pub enum Module {
    /// See [`ModuleConfig::Folder`].
    Folder(folder::Folder),
    /// See [`ModuleConfig::Podcast`].
    Podcast(podcast::Podcast),
    /// See [`ModuleConfig::Jellyfin`].
    Jellyfin(jellyfin::Jellyfin),
    /// See [`ModuleConfig::Plex`].
    Plex(plex::Plex),
    /// See [`ModuleConfig::Tubearchivist`].
    TubeArchivist(tubearchivist::TubeArchivist),
    /// See [`ModuleConfig::Exec`].
    Exec(exec::Exec),
    /// See [`ModuleConfig::Audiobookshelf`].
    Audiobookshelf(audiobookshelf::Audiobookshelf),
    /// See [`ModuleConfig::Forecast`].
    Forecast(forecast::Forecast),
    /// See [`ModuleConfig::Maps`].
    Maps(maps::Maps),
    /// See [`ModuleConfig::Frigate`].
    Frigate(frigate::Frigate),
}

impl Module {
    /// Builds a module. Fails on bad settings, such as a missing secret.
    pub fn new(cfg: &ModuleConfig) -> Result<Self> {
        Ok(match cfg {
            ModuleConfig::Folder(c) => Self::Folder(folder::Folder::new(c)),
            ModuleConfig::Podcast(c) => Self::Podcast(podcast::Podcast::new(c)?),
            ModuleConfig::Jellyfin(c) => Self::Jellyfin(jellyfin::Jellyfin::new(c)?),
            ModuleConfig::Plex(c) => Self::Plex(plex::Plex::new(c)?),
            ModuleConfig::Tubearchivist(c) => {
                Self::TubeArchivist(tubearchivist::TubeArchivist::new(c)?)
            }
            ModuleConfig::Exec(c) => Self::Exec(exec::Exec::new(c)?),
            ModuleConfig::Audiobookshelf(c) => {
                Self::Audiobookshelf(audiobookshelf::Audiobookshelf::new(c)?)
            }
            ModuleConfig::Forecast(c) => Self::Forecast(forecast::Forecast::new(c)?),
            ModuleConfig::Maps(c) => Self::Maps(maps::Maps::new(c)?),
            ModuleConfig::Frigate(c) => Self::Frigate(frigate::Frigate::new(c)?),
        })
    }

    /// Lists up to `limit` entries, newest first where the source has an
    /// order. `query` filters, or names a folder entry's ID to browse into.
    pub async fn list(&self, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        let query = query.map(str::trim).filter(|q| !q.is_empty());
        let mut entries = match self {
            Self::Folder(m) => m.list(query, limit).await?,
            Self::Podcast(m) => m.list(query, limit).await?,
            Self::Jellyfin(m) => m.list(query, limit).await?,
            Self::Plex(m) => m.list(query, limit).await?,
            Self::TubeArchivist(m) => m.list(query, limit).await?,
            Self::Exec(m) => m.list(query, limit).await?,
            Self::Audiobookshelf(m) => m.list(query, limit).await?,
            Self::Forecast(m) => m.list(query, limit).await?,
            Self::Maps(m) => m.list(query, limit).await?,
            Self::Frigate(m) => m.list(query, limit).await?,
        };
        entries.truncate(limit);
        Ok(entries)
    }

    /// Every entry ID the hub should refetch on a schedule (forecast
    /// places); empty for other modules.
    #[must_use]
    pub fn scheduled_ids(&self) -> Vec<String> {
        match self {
            Self::Forecast(m) => m.all_ids(),
            Self::Frigate(m) => m.digest_ids(),
            _ => Vec::new(),
        }
    }

    /// Marks entry `id` watched (or not) on the source. Returns `false` for
    /// modules that have no notion of watched.
    pub async fn set_watched(&self, id: &str, watched: bool) -> Result<bool> {
        match self {
            Self::Plex(m) => m.set_watched(id, watched).await.map(|()| true),
            Self::Jellyfin(m) => m.set_watched(id, watched).await.map(|()| true),
            Self::TubeArchivist(m) => m.set_watched(id, watched).await.map(|()| true),
            Self::Audiobookshelf(m) => m.set_watched(id, watched).await.map(|()| true),
            Self::Folder(_)
            | Self::Podcast(_)
            | Self::Exec(_)
            | Self::Forecast(_)
            | Self::Maps(_)
            | Self::Frigate(_) => Ok(false),
        }
    }

    /// Fetches entry `id`'s original. Downloads go into `dir`, which the
    /// caller creates and later removes.
    pub async fn fetch(&self, id: &str, dir: &Path) -> Result<Fetched> {
        if id.trim().is_empty() {
            bail!("empty item id");
        }
        match self {
            Self::Folder(m) => m.fetch(id).await,
            Self::Podcast(m) => m.fetch(id, dir).await,
            Self::Jellyfin(m) => m.fetch(id, dir).await,
            Self::Plex(m) => m.fetch(id, dir).await,
            Self::TubeArchivist(m) => m.fetch(id, dir).await,
            Self::Exec(m) => m.fetch(id, dir).await,
            Self::Audiobookshelf(m) => m.fetch(id, dir).await,
            Self::Forecast(m) => m.fetch(id, dir).await,
            Self::Maps(m) => m.fetch(id, dir).await,
            Self::Frigate(m) => m.fetch(id, dir).await,
        }
    }
}

/// All configured modules, by name.
#[derive(Debug, Default)]
pub struct Registry {
    modules: Vec<(ModuleConfig, Module)>,
}

impl Registry {
    /// Builds every configured module. Names must be unique and must not be
    /// `file`, which is reserved for `seepd hub add file`.
    pub fn new(configs: &[ModuleConfig]) -> Result<Self> {
        let mut modules: Vec<(ModuleConfig, Module)> = Vec::new();
        for cfg in configs {
            let name = cfg.name();
            if name.is_empty() || name == "file" || name.contains(char::is_whitespace) {
                bail!("module name {name:?} is not allowed");
            }
            if modules.iter().any(|(c, _)| c.name() == name) {
                bail!("two modules are named {name:?}");
            }
            let module =
                Module::new(cfg).map_err(|e| e.context(format!("setting up module {name:?}")))?;
            modules.push((cfg.clone(), module));
        }
        Ok(Self { modules })
    }

    /// The module named `name` and its config.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<(&ModuleConfig, &Module)> {
        self.modules
            .iter()
            .find(|(c, _)| c.name() == name)
            .map(|(c, m)| (c, m))
    }

    /// Every module with its config, in config order.
    pub fn all(&self) -> impl Iterator<Item = (&ModuleConfig, &Module)> {
        self.modules.iter().map(|(c, m)| (c, m))
    }

    /// Summaries of every module, in config order.
    #[must_use]
    pub fn infos(&self) -> Vec<ModuleInfo> {
        self.modules
            .iter()
            .map(|(c, _)| ModuleInfo {
                name: c.name().to_owned(),
                kind: c.kind().to_owned(),
                transport: c.transport(),
                target: c.target(),
                profile: c.default_profile().map(str::to_owned),
            })
            .collect()
    }
}

/// Case-insensitive "does any of `fields` contain `query`".
fn matches(query: Option<&str>, fields: &[Option<&str>]) -> bool {
    let Some(q) = query else { return true };
    let q = q.to_lowercase();
    fields
        .iter()
        .flatten()
        .any(|f| f.to_lowercase().contains(&q))
}
