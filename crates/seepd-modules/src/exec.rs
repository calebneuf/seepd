//! `exec`: run a program on the hub that speaks the exec protocol (v1).
//!
//! seepd appends a verb to the configured command:
//!
//! - `list [query]`: print `{"items": [Entry, ...]}` (or a bare array) on
//!   stdout. `SEEPD_LIMIT` says how many are wanted.
//! - `fetch <id> <dir>`: write the original into `<dir>`, then optionally
//!   print `{"file": "<name in dir>", "title": "...", "kind": "..."}`.
//!   Without that, seepd takes the largest file in `<dir>`.
//!
//! Exit 0 on success; anything else is an error, and the end of stderr is
//! shown to the user. `SEEPD_EXEC_PROTOCOL=1` is set so a program can check
//! it. Full spec: `docs/modules.md`.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use seepd_core::ItemMeta;
use seepd_core::api::Entry;
use seepd_core::module::ExecModule;
use serde::Deserialize;

use crate::Fetched;

#[derive(Debug)]
pub struct Exec {
    program: String,
    args: Vec<String>,
    timeout: Duration,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ListReply {
    Wrapped { items: Vec<Entry> },
    Bare(Vec<Entry>),
}

#[derive(Deserialize, Default)]
struct FetchReply {
    file: Option<String>,
    title: Option<String>,
    kind: Option<String>,
    /// Shelving metadata (`collection`, `series`, `season`, ...).
    #[serde(default)]
    meta: ItemMeta,
    /// A cover image the program also wrote into the dir.
    cover: Option<String>,
}

impl Exec {
    pub fn new(cfg: &ExecModule) -> Result<Self> {
        let Some((program, args)) = cfg.command.split_first() else {
            bail!("`command` is empty");
        };
        Ok(Self {
            program: program.clone(),
            args: args.to_vec(),
            timeout: cfg.timeout.0,
        })
    }

    pub async fn list(&self, query: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        let mut args = vec!["list".to_owned()];
        args.extend(query.map(str::to_owned));
        let timeout = (self.timeout / 10).max(Duration::from_secs(30));
        let out = self.run(&args, timeout, limit).await?;
        let reply: ListReply = serde_json::from_str(out.trim())
            .context("`list` output is not the expected JSON (see docs/modules.md)")?;
        Ok(match reply {
            ListReply::Wrapped { items } | ListReply::Bare(items) => items,
        })
    }

    pub async fn fetch(&self, id: &str, dir: &Path) -> Result<Fetched> {
        let args = ["fetch".to_owned(), id.to_owned(), dir.display().to_string()];
        let out = self.run(&args, self.timeout, 1).await?;
        let reply: FetchReply = match out.trim() {
            "" => FetchReply::default(),
            text => serde_json::from_str(text)
                .context("`fetch` output is not the expected JSON (see docs/modules.md)")?,
        };
        let path = match reply.file {
            Some(name) => {
                if Path::new(&name).components().count() != 1 {
                    bail!("`fetch` named {name:?}; it must be a plain file name inside the dir");
                }
                dir.join(name)
            }
            None => largest_file(dir).await?,
        };
        if !tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file()) {
            bail!("`fetch` did not leave a file at {}", path.display());
        }
        let title = reply.title.unwrap_or_else(|| {
            path.file_stem()
                .map_or_else(|| id.to_owned(), |s| s.to_string_lossy().into_owned())
        });
        let cover = match reply.cover {
            Some(name) if Path::new(&name).components().count() == 1 => {
                let p = dir.join(name);
                let small = tokio::fs::metadata(&p)
                    .await
                    .is_ok_and(|m| m.is_file() && m.len() <= crate::http::MAX_COVER);
                small.then_some(p)
            }
            _ => None,
        };
        Ok(Fetched {
            parts: Vec::new(),
            path,
            title,
            kind: reply.kind,
            owned: true,
            meta: reply.meta,
            cover,
        })
    }

    async fn run(&self, args: &[String], timeout: Duration, limit: usize) -> Result<String> {
        let child = tokio::process::Command::new(&self.program)
            .args(&self.args)
            .args(args)
            .env("SEEPD_EXEC_PROTOCOL", "1")
            .env("SEEPD_LIMIT", limit.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting {}", self.program))?;
        let out = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                anyhow::anyhow!("{} {} timed out after {timeout:?}", self.program, args[0])
            })??;
        let stderr = String::from_utf8_lossy(&out.stderr);
        for line in stderr.lines().filter(|l| !l.trim().is_empty()) {
            tracing::debug!(program = %self.program, "{line}");
        }
        if !out.status.success() {
            let tail: String = {
                let s = stderr.trim();
                let start = s.char_indices().rev().nth(400).map_or(0, |(i, _)| i);
                s[start..].to_owned()
            };
            bail!(
                "{} {} failed ({}): {tail}",
                self.program,
                args[0],
                out.status
            );
        }
        String::from_utf8(out.stdout).context("program output is not UTF-8")
    }
}

async fn largest_file(dir: &Path) -> Result<std::path::PathBuf> {
    let mut best: Option<(u64, std::path::PathBuf)> = None;
    let mut read = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = read.next_entry().await? {
        let meta = entry.metadata().await?;
        if meta.is_file() && best.as_ref().is_none_or(|(size, _)| meta.len() > *size) {
            best = Some((meta.len(), entry.path()));
        }
    }
    best.map(|(_, p)| p)
        .context("`fetch` succeeded but left no file in the dir")
}

#[cfg(test)]
mod tests {
    use seepd_core::HumanDuration;

    use super::*;

    /// A tiny adapter script for this OS, and the command that runs it.
    fn adapter(dir: &Path) -> Vec<String> {
        if cfg!(windows) {
            let path = dir.join("adapter.ps1");
            std::fs::write(
                &path,
                r#"
if ($args[0] -eq 'list') {
  if ($env:SEEPD_EXEC_PROTOCOL -ne '1') { exit 3 }
  '{"items":[{"id":"a1","title":"First","kind":"video","group":"Demo","size":5},{"id":"b2","title":"Second"}]}'
} elseif ($args[0] -eq 'fetch') {
  if ($args[1] -eq 'bad') { [Console]::Error.WriteLine('no such item'); exit 2 }
  Set-Content -NoNewline -Path (Join-Path $args[2] 'out.bin') -Value 'hello'
} else { exit 1 }
"#,
            )
            .unwrap();
            vec![
                "powershell".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                path.display().to_string(),
            ]
        } else {
            let path = dir.join("adapter.sh");
            std::fs::write(
                &path,
                r#"
case "$1" in
  list) [ "$SEEPD_EXEC_PROTOCOL" = 1 ] || exit 3
        echo '{"items":[{"id":"a1","title":"First","kind":"video","group":"Demo","size":5},{"id":"b2","title":"Second"}]}' ;;
  fetch) [ "$2" = bad ] && { echo 'no such item' >&2; exit 2; }
         printf hello > "$3/out.bin" ;;
  *) exit 1 ;;
esac
"#,
            )
            .unwrap();
            vec!["sh".into(), path.display().to_string()]
        }
    }

    #[tokio::test]
    async fn speaks_the_protocol() {
        let dir = tempfile::tempdir().unwrap();
        let m = Exec::new(&ExecModule {
            name: "x".into(),
            command: adapter(dir.path()),
            timeout: HumanDuration(Duration::from_secs(60)),
            profile: None,
        })
        .unwrap();

        let items = m.list(None, 10).await.unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].group.as_deref(), Some("Demo"));
        assert_eq!(items[1].kind, "file", "kind defaults to file");

        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let got = m.fetch("a1", &work).await.unwrap();
        assert_eq!(std::fs::read(&got.path).unwrap(), b"hello");
        assert_eq!(got.title, "out");
        assert!(got.owned);

        let err = m.fetch("bad", &work).await.unwrap_err().to_string();
        assert!(err.contains("no such item"), "{err}");
    }
}
