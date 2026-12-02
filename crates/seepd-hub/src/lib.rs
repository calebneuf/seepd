//! The hub role: runs source modules, transforms content into small
//! artifacts, and publishes them for edges to seep.
//!
//! `file` publishes a local file as-is; every other module comes from
//! `[[hub.module]]` in the config (see `seepd-modules`) and runs as a
//! background task.

mod api;
mod blob_events;
mod control;
mod jobs;
mod state;

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result};
use iroh_blobs::BlobsProtocol;
use iroh_blobs::store::fs::FsStore;
use seepd_core::Config;
use seepd_link::{BLOBS_ALPN, CONTROL_ALPN};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub use jobs::{Jobs, transform};
pub use state::{Hub, PAIR_TICKET_TTL, Publish};

/// Database migrations, oldest first. Append only.
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_edge_requests.sql"),
];

/// The hub's directory inside the data dir.
pub const DIR: &str = "hub";

/// A started hub. Call [`RunningHub::shutdown`] to stop it cleanly.
pub struct RunningHub {
    /// Shared state, for in-process callers such as tests.
    pub state: Arc<Hub>,
    /// Module task runner.
    pub jobs: Arc<Jobs>,
    /// Where the local API is listening.
    pub api_addr: SocketAddr,
    router: iroh::protocol::Router,
    api_stop: oneshot::Sender<()>,
    api_task: JoinHandle<std::io::Result<()>>,
    refreshers: Vec<JoinHandle<()>>,
}

impl RunningHub {
    /// Opens storage, binds the endpoint and API, and starts serving.
    pub async fn start(config: &Config) -> Result<Self> {
        let dir = std::path::absolute(config.general.data_dir.join(DIR))?;
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("creating data directory {}", dir.display()))?;

        // Check module settings (missing secrets, duplicate names) before
        // opening anything else, so a config mistake fails fast and clean.
        let modules = seepd_modules::Registry::new(&config.hub.modules)?;
        let db = seepd_db::open(&dir.join("hub.db"), MIGRATIONS).context("opening hub database")?;
        let key = seepd_link::identity::load_or_create(&dir.join("node.key"))?;
        let store = FsStore::load(dir.join("blobs"))
            .await
            .context("opening blob store")?;
        let endpoint = seepd_link::bind(&config.link, key).await?;

        let state = Arc::new(Hub::new(db, store.clone(), endpoint.clone())?);
        let jobs = Arc::new(Jobs::new(state.clone(), modules, config, dir.join("work"))?);
        let refreshers = jobs.start_refreshers();
        let blobs = BlobsProtocol::new(&store, Some(blob_events::blob_events(state.clone())));
        let router = iroh::protocol::Router::builder(endpoint)
            .accept(BLOBS_ALPN, blobs)
            .accept(CONTROL_ALPN, control::ControlProtocol(jobs.clone()))
            .spawn();

        let listener = tokio::net::TcpListener::bind(config.hub.api_listen)
            .await
            .with_context(|| format!("binding API on {}", config.hub.api_listen))?;
        let api_addr = listener.local_addr()?;
        let (api_stop, stop_rx) = oneshot::channel();
        let app = api::router(jobs.clone());
        let api_task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    stop_rx.await.ok();
                })
                .await
        });

        tracing::info!(
            node_id = %state.node_id(),
            api = %api_addr,
            modules = config.hub.modules.len(),
            "hub ready"
        );
        Ok(Self {
            state,
            jobs,
            api_addr,
            router,
            api_stop,
            api_task,
            refreshers,
        })
    }

    /// Stops serving and flushes storage.
    pub async fn shutdown(self) -> Result<()> {
        for r in &self.refreshers {
            r.abort();
        }
        self.api_stop.send(()).ok();
        self.api_task.await??;
        // Also shuts down the blob store (BlobsProtocol::shutdown).
        self.router.shutdown().await?;
        tracing::info!("hub stopped");
        Ok(())
    }
}

/// Runs the hub until `shutdown` completes.
pub async fn run(config: &Config, shutdown: impl Future<Output = ()>) -> Result<()> {
    let hub = RunningHub::start(config).await?;
    shutdown.await;
    hub.shutdown().await
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use seepd_core::LinkMode;

    use super::*;

    fn test_config(root: &std::path::Path) -> Config {
        let mut config = Config::default();
        config.general.data_dir = root.to_path_buf();
        config.link.mode = LinkMode::Direct;
        config.link.bind = Some("127.0.0.1:0".parse().unwrap());
        config.hub.api_listen = "127.0.0.1:0".parse().unwrap();
        config
    }

    #[tokio::test]
    async fn publishes_files_to_feed_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let file = dir.path().join("hello.txt");
        std::fs::write(&file, b"hello seep").unwrap();

        let hub = RunningHub::start(&config).await.unwrap();
        let node_id = hub.state.node_id();
        let (_, item_id) = hub.state.ingest_file(&file).await.unwrap();
        let feed = hub.state.feed(0, 10, Duration::ZERO).await.unwrap();
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].item_id, item_id);
        assert_eq!(feed[0].blobs[0].name, "hello.txt");
        assert_eq!(feed[0].title, "hello", "titled without the extension");
        assert_eq!(feed[0].kind, "file");
        assert_eq!(feed[0].total_size(), 10);
        hub.shutdown().await.unwrap();

        // Same identity and data after a restart.
        let hub = RunningHub::start(&config).await.unwrap();
        assert_eq!(hub.state.node_id(), node_id);
        assert_eq!(
            hub.state.feed(0, 10, Duration::ZERO).await.unwrap().len(),
            1
        );
        assert!(
            hub.state.ingest_file(dir.path()).await.is_err(),
            "directories are rejected"
        );
        hub.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn feed_long_poll_wakes_on_publish() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let file = dir.path().join("a.bin");
        std::fs::write(&file, [7u8; 100]).unwrap();
        let hub = RunningHub::start(&config).await.unwrap();

        let state = hub.state.clone();
        let waiter = tokio::spawn(async move { state.feed(0, 10, Duration::from_secs(20)).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        let started = Instant::now();
        hub.state.ingest_file(&file).await.unwrap();
        let got = waiter.await.unwrap().unwrap();
        assert_eq!(got.len(), 1);
        assert!(started.elapsed() < Duration::from_secs(5));
        hub.shutdown().await.unwrap();
    }

    /// Polls until task `id` leaves the in-flight states.
    async fn wait_task(hub: &RunningHub, id: i64) -> seepd_core::api::TaskInfo {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let task = hub
                .state
                .tasks(50)
                .unwrap()
                .into_iter()
                .find(|t| t.id == id)
                .unwrap();
            if !matches!(task.state.as_str(), "queued" | "fetching" | "transforming") {
                return task;
            }
            assert!(
                Instant::now() < deadline,
                "task {id} stuck in {}",
                task.state
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn folder_config(root: &std::path::Path, watch: &std::path::Path) -> Config {
        let mut config = test_config(root);
        config.hub.modules.push(seepd_core::ModuleConfig::Folder(
            seepd_core::module::FolderModule {
                name: "watch".into(),
                path: watch.to_path_buf(),
                profile: None,
            },
        ));
        config
    }

    fn settle(path: &std::path::Path) {
        let old = std::time::SystemTime::now() - Duration::from_secs(600);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }

    #[tokio::test]
    async fn module_task_fetches_and_publishes() {
        let dir = tempfile::tempdir().unwrap();
        let watch = dir.path().join("watch");
        std::fs::create_dir(&watch).unwrap();
        let file = watch.join("Talk 1.mp4");
        std::fs::write(&file, b"not really a video").unwrap();
        settle(&file);
        let hub = RunningHub::start(&folder_config(&dir.path().join("data"), &watch))
            .await
            .unwrap();

        let entries = hub
            .jobs
            .modules
            .get("watch")
            .unwrap()
            .1
            .list(None, 10)
            .await
            .unwrap();
        assert_eq!(entries[0].id, "Talk 1.mp4");

        let spec = |args: &[&str], profile: Option<&str>| seepd_core::TaskSpec {
            module: "watch".into(),
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            profile: profile.map(str::to_owned),
            priority: Default::default(),
            budget: None,
        };
        let ids = hub
            .jobs
            .submit(&spec(&["Talk 1.mp4", "missing.mp4"], None))
            .unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(wait_task(&hub, ids[0]).await.state, "ready");
        let failed = wait_task(&hub, ids[1]).await;
        assert_eq!(failed.state, "failed");
        assert!(failed.error.unwrap().contains("missing.mp4"));

        let feed = hub.state.feed(0, 10, Duration::ZERO).await.unwrap();
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].title, "Talk 1");
        assert_eq!(feed[0].kind, "video");
        assert!(file.exists(), "folder originals are never deleted");

        assert!(
            hub.jobs
                .submit(&spec(&["x"], Some("no-such-profile")))
                .is_err()
        );
        assert!(hub.jobs.submit(&spec(&[], None)).is_err());
        hub.shutdown().await.unwrap();
    }

    type Calls = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    /// A TubeArchivist stand-in that records `/api/watched/` calls.
    async fn fake_tubearchivist() -> (String, Calls) {
        use axum::routing::{get, post};
        let seen: Calls = Calls::default();
        let log = seen.clone();
        let app = axum::Router::new()
            .route(
                "/api/video/v1/",
                get(|| async {
                    axum::Json(serde_json::json!({"data": {
                        "youtube_id": "v1", "title": "Clip", "media_url": "/media/v1.mp4",
                        "channel": {"channel_name": "Chan"}}}))
                }),
            )
            .route("/media/v1.mp4", get(|| async { "video bytes" }))
            .route(
                "/api/watched/",
                post(move |body: String| {
                    let log = log.clone();
                    async move {
                        log.lock().unwrap().push(body);
                        "{}"
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (url, seen)
    }

    #[tokio::test]
    async fn watched_status_reaches_the_source_when_asked() {
        let (url, seen) = fake_tubearchivist().await;
        for sync in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut config = test_config(dir.path());
            config
                .hub
                .modules
                .push(seepd_core::ModuleConfig::Tubearchivist(
                    seepd_core::module::TubeArchivistModule {
                        name: "tubes".into(),
                        url: url.clone(),
                        token: seepd_core::Secret("t".into()),
                        profile: None,
                        sync_watched: sync,
                    },
                ));
            let hub = RunningHub::start(&config).await.unwrap();
            let ids = hub
                .jobs
                .submit(&seepd_core::TaskSpec {
                    module: "tubes".into(),
                    args: vec!["v1".into()],
                    profile: None,
                    priority: Default::default(),
                    budget: None,
                })
                .unwrap();
            let task = wait_task(&hub, ids[0]).await;
            assert_eq!(task.state, "ready", "{:?}", task.error);
            let item = hub.state.feed(0, 10, Duration::ZERO).await.unwrap()[0].item_id;
            assert_eq!(
                hub.state.item_source(item).unwrap(),
                Some(("tubes".to_owned(), "v1".to_owned()))
            );
            seen.lock().unwrap().clear();
            hub.jobs.set_watched(item, true).await.unwrap();
            hub.jobs.set_watched(9999, true).await.unwrap();
            let calls = seen.lock().unwrap().clone();
            if sync {
                assert_eq!(calls.len(), 1);
                let body: serde_json::Value = serde_json::from_str(&calls[0]).unwrap();
                assert_eq!(body, serde_json::json!({"id": "v1", "is_watched": true}));
            } else {
                assert!(calls.is_empty(), "off by default");
            }
            hub.shutdown().await.unwrap();
        }
    }

    #[tokio::test]
    async fn resent_requests_answer_once_reused_numbers_queue_anew() {
        let dir = tempfile::tempdir().unwrap();
        let watch = dir.path().join("watch");
        std::fs::create_dir(&watch).unwrap();
        for name in ["a.mp4", "b.mp4"] {
            std::fs::write(watch.join(name), b"x").unwrap();
            settle(&watch.join(name));
        }
        let hub = RunningHub::start(&folder_config(&dir.path().join("data"), &watch))
            .await
            .unwrap();
        let edge = hub.state.node_id();
        let spec = |item: &str| seepd_core::TaskSpec {
            module: "watch".into(),
            args: vec![item.to_owned()],
            profile: None,
            priority: Default::default(),
            budget: None,
        };
        let first = hub.jobs.submit_once(edge, 1, &spec("a.mp4")).unwrap();
        let resent = hub.jobs.submit_once(edge, 1, &spec("a.mp4")).unwrap();
        assert_eq!(first, resent, "a resend is answered, not queued twice");
        let reused = hub.jobs.submit_once(edge, 1, &spec("b.mp4")).unwrap();
        assert_ne!(first, reused, "same number, different item: a new task");
        assert_eq!(
            hub.jobs.submit_once(edge, 1, &spec("b.mp4")).unwrap(),
            reused
        );
        hub.shutdown().await.unwrap();
    }

    /// Needs ffmpeg on PATH; skipped otherwise.
    #[tokio::test]
    async fn joins_parts_into_one_file() {
        let has_ffmpeg = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !has_ffmpeg {
            eprintln!("skipping: ffmpeg not on PATH");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut parts = Vec::new();
        for (i, name) in ["it's one.wav", "two.wav"].iter().enumerate() {
            let p = dir.path().join(name);
            let made = std::process::Command::new("ffmpeg")
                .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
                .arg(format!("sine=frequency={}:duration=1", 300 + i * 100))
                .arg(&p)
                .status()
                .unwrap();
            assert!(made.success());
            parts.push(p);
        }
        let one = std::fs::metadata(&parts[0]).unwrap().len();
        let out = dir.path().join("joined.wav");
        crate::jobs::join(
            std::path::Path::new("ffmpeg"),
            &parts,
            dir.path(),
            &[],
            &out,
        )
        .await
        .unwrap();
        let joined = std::fs::metadata(&out).unwrap().len();
        assert!(
            joined > one * 3 / 2,
            "{joined} vs {one}: both parts are in it"
        );
    }

    /// Needs ffmpeg with libopus on PATH; skipped otherwise.
    #[tokio::test]
    async fn profile_transcodes_with_ffmpeg() {
        let has_ffmpeg = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !has_ffmpeg {
            eprintln!("skipping: ffmpeg not on PATH");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let watch = dir.path().join("watch");
        std::fs::create_dir(&watch).unwrap();
        let wav = watch.join("tone.wav");
        let made = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("sine=frequency=440:duration=5")
            .arg(&wav)
            .status()
            .unwrap();
        assert!(made.success());
        settle(&wav);
        let wav_size = std::fs::metadata(&wav).unwrap().len();

        let hub = RunningHub::start(&folder_config(&dir.path().join("data"), &watch))
            .await
            .unwrap();
        let ids = hub
            .jobs
            .submit(&seepd_core::TaskSpec {
                module: "watch".into(),
                args: vec!["tone.wav".into()],
                profile: Some("audio-speech".into()),
                priority: Default::default(),
                budget: None,
            })
            .unwrap();
        let task = wait_task(&hub, ids[0]).await;
        assert_eq!(task.state, "ready", "{:?}", task.error);
        let feed = hub.state.feed(0, 10, Duration::ZERO).await.unwrap();
        assert_eq!(feed[0].blobs[0].name, "tone.opus");
        assert_eq!(feed[0].kind, "audio");
        assert!(
            feed[0].total_size() * 5 < wav_size,
            "speech profile shrinks audio"
        );
        hub.shutdown().await.unwrap();
    }
}
