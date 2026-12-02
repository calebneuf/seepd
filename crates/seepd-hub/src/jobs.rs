//! Module tasks: fetch an original through a module, shrink it with an
//! ffmpeg profile, publish it. Runs in the background; `GET /api/tasks`
//! shows progress.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use seepd_core::api::{Catalog, ProfileInfo};
use seepd_core::{Config, Profile, TaskSpec};
use seepd_link::EndpointId;
use seepd_modules::Registry;
use tokio::sync::Semaphore;

use crate::state::{Hub, Publish};

/// Profile names that mean "send the original as-is", overriding a
/// module's default profile.
const PASSTHROUGH: &[&str] = &["none", "original", "passthrough"];

/// Runs module tasks for the hub.
#[derive(Debug)]
pub struct Jobs {
    /// The hub they publish into.
    pub hub: Arc<Hub>,
    /// Configured modules.
    pub modules: Registry,
    profiles: BTreeMap<String, Profile>,
    ffmpeg: PathBuf,
    work: PathBuf,
    slots: Semaphore,
    /// Serializes edge submits so a resend can't race the original.
    submits: std::sync::Mutex<()>,
}

impl Jobs {
    /// `work` holds downloads and transcodes
    /// in flight; anything left there from a previous run is removed.
    pub fn new(hub: Arc<Hub>, modules: Registry, config: &Config, work: PathBuf) -> Result<Self> {
        if work.exists() {
            std::fs::remove_dir_all(&work)
                .with_context(|| format!("clearing {}", work.display()))?;
        }
        std::fs::create_dir_all(&work)?;
        let interrupted = hub.fail_interrupted()?;
        if interrupted > 0 {
            tracing::warn!(
                interrupted,
                "tasks interrupted by the last shutdown were marked failed"
            );
        }
        Ok(Self {
            hub,
            modules,
            profiles: config.hub.all_profiles(),
            ffmpeg: config.hub.ffmpeg.clone(),
            work,
            slots: Semaphore::new(config.hub.max_jobs.max(1)),
            submits: std::sync::Mutex::new(()),
        })
    }

    /// Tells hub item `item_id`'s source it was watched (or not), if its
    /// module has `sync_watched` on. Items from `add file`, removed
    /// modules, or modules without watched status are quietly skipped.
    pub async fn set_watched(&self, item_id: i64, watched: bool) -> Result<()> {
        let Some((module, entry)) = self.hub.item_source(item_id)? else {
            return Ok(());
        };
        let Some((cfg, m)) = self.modules.get(&module) else {
            return Ok(());
        };
        if !cfg.sync_watched() {
            return Ok(());
        }
        if m.set_watched(&entry, watched).await? {
            tracing::info!(item_id, module, entry, watched, "watched status passed on");
        }
        Ok(())
    }

    /// Starts a timer per module that refetches on its own (forecasts):
    /// every place right away, then every `refresh`.
    pub fn start_refreshers(self: &Arc<Self>) -> Vec<tokio::task::JoinHandle<()>> {
        let mut out = Vec::new();
        for (cfg, module) in self.modules.all() {
            let Some(every) = cfg.refresh() else { continue };
            let ids = module.scheduled_ids();
            if ids.is_empty() {
                continue;
            }
            let jobs = self.clone();
            let spec = TaskSpec {
                module: cfg.name().to_owned(),
                args: ids,
                profile: None,
                priority: seepd_core::Priority::default(),
                budget: None,
            };
            out.push(tokio::spawn(async move {
                loop {
                    match jobs.submit(&spec) {
                        Ok(ids) => tracing::info!(module = %spec.module, tasks = ids.len(), "scheduled refresh"),
                        Err(e) => tracing::warn!(module = %spec.module, "scheduled refresh failed: {e:#}"),
                    }
                    tokio::time::sleep(every).await;
                }
            }));
        }
        out
    }

    /// Modules and profiles, for edges choosing what to fetch.
    pub fn catalog(&self) -> Catalog {
        Catalog {
            modules: self.modules.infos(),
            profiles: self
                .profiles
                .iter()
                .map(|(name, p)| ProfileInfo {
                    name: name.clone(),
                    kind: p.kind.clone(),
                    kbps: p.kbps,
                })
                .collect(),
        }
    }

    /// [`Self::submit`] for an edge's request `request`: the first time it
    /// queues the tasks; a resend returns the same task IDs.
    pub fn submit_once(
        self: &Arc<Self>,
        edge: EndpointId,
        request: i64,
        spec: &TaskSpec,
    ) -> Result<Vec<i64>> {
        let _one_at_a_time = self
            .submits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(ids) = self.hub.edge_request(edge, request)?
            && self.same_request(&ids, spec)?
        {
            return Ok(ids);
        }
        // New, or a number the edge reused for something else (edges before
        // 0.0.5 restarted their numbering after "Clear finished").
        let ids = self.submit(spec)?;
        self.hub.record_edge_request(edge, request, &ids)?;
        tracing::info!(edge = %edge.fmt_short(), module = %spec.module, tasks = ids.len(), "edge queued tasks");
        Ok(ids)
    }

    /// Whether the tasks `ids` were made for `spec`: same module, same first
    /// item. A resend matches; a reused request number doesn't.
    fn same_request(&self, ids: &[i64], spec: &TaskSpec) -> Result<bool> {
        let Some(first) = ids.first() else {
            return Ok(false);
        };
        Ok(self
            .hub
            .tasks_by_id(std::slice::from_ref(first))?
            .first()
            .is_some_and(|t| t.module == spec.module && t.args.first() == spec.args.first()))
    }

    /// Checks `spec` and queues one task per item ID in `spec.args`.
    /// Returns the task IDs; the work happens in the background.
    pub fn submit(self: &Arc<Self>, spec: &TaskSpec) -> Result<Vec<i64>> {
        let Some((cfg, _)) = self.modules.get(&spec.module) else {
            bail!("unknown module `{}` (see `seepd hub modules`)", spec.module);
        };
        if spec.args.is_empty() {
            bail!(
                "give at least one item ID (see `seepd hub browse {}`)",
                spec.module
            );
        }
        let profile = match spec.profile.as_deref().or(cfg.default_profile()) {
            Some(p) if PASSTHROUGH.contains(&p) => None,
            Some(p) => {
                let profile = self.profiles.get(p).with_context(|| {
                    let known: Vec<_> = self.profiles.keys().map(String::as_str).collect();
                    format!("unknown profile `{p}`; known: {}, none", known.join(", "))
                })?;
                Some((p.to_owned(), profile.clone()))
            }
            None => None,
        };
        let mut ids = Vec::new();
        for item in &spec.args {
            let task_id = self.hub.create_task(
                &spec.module,
                std::slice::from_ref(item),
                profile.as_ref().map(|(n, _)| n.as_str()),
                "queued",
            )?;
            ids.push(task_id);
            let jobs = self.clone();
            let module = spec.module.clone();
            let item = item.clone();
            let profile = profile.clone();
            tokio::spawn(async move {
                let profile = profile.as_ref().map(|(n, p)| (n.as_str(), p));
                if let Err(err) = jobs.run(task_id, &module, &item, profile).await {
                    tracing::warn!(task_id, module, item, "task failed: {err:#}");
                    if let Err(e) =
                        jobs.hub
                            .set_task_state(task_id, "failed", Some(&format!("{err:#}")))
                    {
                        tracing::error!(task_id, "cannot record failure: {e:#}");
                    }
                }
            });
        }
        Ok(ids)
    }

    async fn run(
        &self,
        task_id: i64,
        module: &str,
        item: &str,
        profile: Option<(&str, &Profile)>,
    ) -> Result<()> {
        let _slot = self.slots.acquire().await?;
        let dir = self.work.join(format!("task-{task_id}"));
        tokio::fs::create_dir_all(&dir).await?;
        let result = self.run_in(task_id, module, item, profile, &dir).await;
        if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
            tracing::warn!(dir = %dir.display(), "cannot clean up: {e}");
        }
        result
    }

    async fn run_in(
        &self,
        task_id: i64,
        module: &str,
        item: &str,
        profile: Option<(&str, &Profile)>,
        dir: &Path,
    ) -> Result<()> {
        let (_, m) = self.modules.get(module).context("module was removed")?;
        self.hub.set_task_state(task_id, "fetching", None)?;
        tracing::info!(task_id, module, item, "fetching");
        let mut fetched = m.fetch(item, dir).await?;
        // Say what quality it seeps at, so the edge can show it.
        fetched.meta.profile = Some(profile.map_or("none", |(n, _)| n).to_owned());
        let profile = profile.map(|(_, p)| p);

        let out_dir = dir.join("out");
        tokio::fs::create_dir_all(&out_dir).await?;

        // Several parts (an audiobook's chapters): join them into one file,
        // shrinking on the way if there is a profile.
        if !fetched.parts.is_empty() {
            let mut inputs = vec![fetched.path.clone()];
            inputs.extend(fetched.parts.iter().cloned());
            self.hub.set_task_state(task_id, "transforming", None)?;
            let (args, ext, kind): (&[String], String, Option<&str>) = match profile {
                Some(p) => (&p.ffmpeg, p.ext.clone(), Some(&p.kind)),
                None => (
                    &[],
                    fetched
                        .path
                        .extension()
                        .map_or_else(|| "mka".to_owned(), |e| e.to_string_lossy().into_owned()),
                    fetched.kind.as_deref(),
                ),
            };
            let out = out_dir.join(format!(
                "{}.{ext}",
                seepd_modules::safe_file_name(&fetched.title)
            ));
            tracing::info!(task_id, parts = inputs.len(), out = %out.display(), "joining parts");
            join(&self.ffmpeg, &inputs, dir, args, &out).await?;
            self.hub
                .publish(
                    task_id,
                    Publish {
                        path: &out,
                        title: &fetched.title,
                        kind,
                        meta: fetched.meta.clone(),
                        cover: fetched.cover.as_deref(),
                    },
                )
                .await?;
            return Ok(());
        }

        let Some(profile) = profile else {
            self.hub
                .publish(
                    task_id,
                    Publish {
                        path: &fetched.path,
                        title: &fetched.title,
                        kind: fetched.kind.as_deref(),
                        meta: fetched.meta.clone(),
                        cover: fetched.cover.as_deref(),
                    },
                )
                .await?;
            return Ok(());
        };
        self.hub.set_task_state(task_id, "transforming", None)?;
        let out = out_dir.join(format!(
            "{}.{}",
            seepd_modules::safe_file_name(&fetched.title),
            profile.ext
        ));
        tracing::info!(task_id, out = %out.display(), "transforming");
        transform(&self.ffmpeg, &fetched.path, profile, &out).await?;
        let before = tokio::fs::metadata(&fetched.path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        let after = tokio::fs::metadata(&out).await?.len();
        tracing::info!(task_id, before, after, "transformed");
        self.hub
            .publish(
                task_id,
                Publish {
                    path: &out,
                    title: &fetched.title,
                    kind: Some(&profile.kind),
                    meta: fetched.meta.clone(),
                    cover: fetched.cover.as_deref(),
                },
            )
            .await?;
        Ok(())
    }
}

/// Joins `parts` in order into `out` with ffmpeg's concat demuxer, applying
/// `args` (a profile's options, or none to copy the streams as they are).
pub async fn join(
    ffmpeg: &Path,
    parts: &[PathBuf],
    dir: &Path,
    args: &[String],
    out: &Path,
) -> Result<()> {
    // One `file '<path>'` line per part. Forward slashes work everywhere;
    // a quote inside a path is written as '\'' (close, escaped, reopen).
    let mut list = String::new();
    for p in parts {
        let path = std::path::absolute(p)?;
        let path = path
            .to_string_lossy()
            .replace('\\', "/")
            .replace('\'', r"'\''");
        list.push_str(&format!("file '{path}'\n"));
    }
    let list_path = dir.join("parts.txt");
    tokio::fs::write(&list_path, list).await?;
    let copy = [
        "-map".to_owned(),
        "0:a".to_owned(),
        "-c".to_owned(),
        "copy".to_owned(),
    ];
    let args: &[String] = if args.is_empty() { &copy } else { args };
    let inputs = [
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        list_path.into_os_string(),
    ];
    run_ffmpeg(ffmpeg, &inputs, args, out).await
}

/// Runs ffmpeg: `-i input <profile args> output`.
pub async fn transform(ffmpeg: &Path, input: &Path, profile: &Profile, out: &Path) -> Result<()> {
    let inputs = ["-i".into(), input.as_os_str().to_owned()];
    run_ffmpeg(ffmpeg, &inputs, &profile.ffmpeg, out).await
}

async fn run_ffmpeg(
    ffmpeg: &Path,
    inputs: &[std::ffi::OsString],
    args: &[String],
    out: &Path,
) -> Result<()> {
    let child = tokio::process::Command::new(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"])
        .args(inputs)
        .args(args)
        .arg(out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let child = match child {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
            "ffmpeg not found at `{}`: install it, set `hub.ffmpeg`, or add with `--profile none`",
            ffmpeg.display()
        ),
        Err(e) => return Err(e).context("starting ffmpeg"),
    };
    let output = child.wait_with_output().await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: Vec<_> = stderr.lines().rev().take(5).collect();
        let tail: Vec<_> = tail.into_iter().rev().collect();
        bail!("ffmpeg failed ({}): {}", output.status, tail.join(" | "));
    }
    Ok(())
}
