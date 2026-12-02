//! `folder`: files in a directory on the hub.
//!
//! The simplest way to plug in any other app: point it at a share, point
//! this module at the same share. Files still being written (changed in the
//! last minute, or with a partial-download extension) are skipped.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use seepd_core::api::Entry;
use seepd_core::module::FolderModule;

use crate::Fetched;

/// Files younger than this may still be growing.
const SETTLE: Duration = Duration::from_secs(60);
const MAX_DEPTH: usize = 4;
const PARTIAL: &[&str] = &["part", "tmp", "crdownload", "partial", "!qb", "ytdl"];

#[derive(Debug)]
pub struct Folder {
    root: PathBuf,
}

impl Folder {
    pub fn new(cfg: &FolderModule) -> Self {
        Self {
            root: cfg.path.clone(),
        }
    }

    pub async fn list(&self, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        let root = self.root.clone();
        let query = query.map(str::to_owned);
        tokio::task::spawn_blocking(move || scan(&root, query.as_deref(), limit)).await?
    }

    pub async fn fetch(&self, id: &str) -> Result<Fetched> {
        let root = tokio::fs::canonicalize(&self.root)
            .await
            .with_context(|| format!("opening {}", self.root.display()))?;
        let path = tokio::fs::canonicalize(root.join(id))
            .await
            .with_context(|| format!("no file {id:?} in {}", self.root.display()))?;
        if !path.starts_with(&root) {
            bail!("{id:?} is outside {}", self.root.display());
        }
        if !tokio::fs::metadata(&path).await?.is_file() {
            bail!("{id:?} is not a file");
        }
        Ok(Fetched {
            parts: Vec::new(),
            title: title_of(&path),
            path,
            kind: None,
            owned: false,
            meta: seepd_core::ItemMeta::default(),
            cover: None,
        })
    }
}

fn title_of(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn scan(root: &Path, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
    let now = SystemTime::now();
    let mut found: Vec<(SystemTime, Entry)> = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let read = std::fs::read_dir(&dir).with_context(|| format!("listing {}", dir.display()))?;
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let path = entry.path();
            if meta.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
            if ext.is_some_and(|e| PARTIAL.contains(&e.as_str())) {
                continue;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if now.duration_since(modified).unwrap_or_default() < SETTLE {
                continue;
            }
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let id = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let group = rel
                .parent()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .filter(|p| !p.is_empty());
            if !crate::matches(query, &[Some(&id)]) {
                continue;
            }
            found.push((
                modified,
                Entry {
                    title: title_of(&path),
                    kind: seepd_core::manifest::kind_of_file_name(&name).to_owned(),
                    group,
                    size: Some(meta.len()),
                    date: None,
                    duration_secs: None,
                    id,
                },
            ));
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    Ok(found.into_iter().take(limit).map(|(_, e)| e).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn age(path: &Path) {
        let old = SystemTime::now() - Duration::from_secs(600);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }

    #[tokio::test]
    async fn lists_settled_files_and_blocks_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("Channel A");
        std::fs::create_dir(&sub).unwrap();
        for (p, settled) in [
            (sub.join("ep1.mp4"), true),
            (dir.path().join("new.mkv"), false),
            (dir.path().join("half.mp4.part"), true),
        ] {
            std::fs::write(&p, b"x").unwrap();
            if settled {
                age(&p);
            }
        }
        let m = Folder::new(&FolderModule {
            name: "f".into(),
            path: dir.path().to_path_buf(),
            profile: None,
        });
        let items = m.list(None, 10).await.unwrap();
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].id, "Channel A/ep1.mp4");
        assert_eq!(items[0].group.as_deref(), Some("Channel A"));
        assert_eq!(items[0].kind, "video");

        let got = m.fetch("Channel A/ep1.mp4").await.unwrap();
        assert_eq!(got.title, "ep1");
        assert!(!got.owned);
        assert!(m.fetch("../../etc/passwd").await.is_err());
        assert!(m.fetch("Channel A").await.is_err());
    }
}
