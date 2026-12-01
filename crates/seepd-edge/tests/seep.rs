//! End-to-end: a real hub and a real edge, talking iroh over loopback.

// Helpers outside #[test] fns are still test code.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use seepd_core::{Config, LinkMode, Rate};
use seepd_edge::{EdgeStatus, ItemStatus};
use seepd_hub::RunningHub;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

fn config(root: &Path, max_rate: Rate) -> Config {
    let mut config = Config::default();
    config.general.data_dir = root.to_path_buf();
    config.link.mode = LinkMode::Direct;
    config.link.bind = Some("127.0.0.1:0".parse().unwrap());
    config.hub.api_listen = "127.0.0.1:0".parse().unwrap();
    config.edge.max_rate = max_rate;
    config
}

/// Deterministic, non-repeating-ish test data.
fn test_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + i / 251) % 251) as u8).collect()
}

struct RunningEdge {
    stop: oneshot::Sender<()>,
    task: JoinHandle<anyhow::Result<()>>,
}

impl RunningEdge {
    fn start(config: &Config) -> Self {
        let config = config.clone();
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            seepd_edge::run(&config, async {
                stopped.await.ok();
            })
            .await
        });
        Self { stop, task }
    }

    async fn stop(self) {
        self.stop.send(()).ok();
        self.task.await.unwrap().unwrap();
    }
}

async fn wait_for(
    config: &Config,
    timeout: Duration,
    mut done: impl FnMut(&ItemStatus) -> bool,
) -> EdgeStatus {
    let deadline = Instant::now() + timeout;
    loop {
        let status = seepd_edge::status(config).unwrap();
        if status.items.first().is_some_and(&mut done) {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "timed out; last status: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn library_file(status: &EdgeStatus, name: &str) -> PathBuf {
    status
        .library
        .join(status.items[0].id.to_string())
        .join(name)
}

#[tokio::test(flavor = "multi_thread")]
async fn seeps_a_file_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let hub_cfg = config(&tmp.path().join("home"), Rate(0));
    let edge_cfg = config(&tmp.path().join("van"), Rate(100_000_000));

    let hub = RunningHub::start(&hub_cfg).await.unwrap();
    let data = test_bytes(300_000);
    let source = tmp.path().join("episode.webm");
    std::fs::write(&source, &data).unwrap();

    let ticket = hub.state.create_pair_ticket().unwrap();
    seepd_edge::pair(&edge_cfg, &ticket, "van").await.unwrap();
    // Tickets are single-use.
    assert!(seepd_edge::pair(&edge_cfg, &ticket, "van").await.is_err());

    hub.state.ingest_file(&source).await.unwrap();
    let edge = RunningEdge::start(&edge_cfg);
    let status = wait_for(&edge_cfg, Duration::from_secs(30), |i| {
        i.state == "complete"
    })
    .await;
    assert_eq!(status.items[0].have, data.len() as u64);
    assert_eq!(
        std::fs::read(library_file(&status, "episode.webm")).unwrap(),
        data
    );

    // A second file published while the edge is connected arrives too.
    let second = tmp.path().join("notes.txt");
    std::fs::write(&second, b"second").unwrap();
    hub.state.ingest_file(&second).await.unwrap();
    let status = wait_for(&edge_cfg, Duration::from_secs(30), |i| {
        i.title == "notes.txt" && i.state == "complete"
    })
    .await;
    assert_eq!(
        std::fs::read(library_file(&status, "notes.txt")).unwrap(),
        b"second"
    );

    edge.stop().await;
    hub.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn rate_cap_holds_and_transfer_resumes_after_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let hub_cfg = config(&tmp.path().join("home"), Rate(0));
    // 1 Mbps = 125 kB/s.
    let slow = Rate(1_000_000);
    let mut edge_cfg = config(&tmp.path().join("van"), slow);

    let hub = RunningHub::start(&hub_cfg).await.unwrap();
    let data = test_bytes(1_000_000);
    let source = tmp.path().join("big.bin");
    std::fs::write(&source, &data).unwrap();
    let ticket = hub.state.create_pair_ticket().unwrap();
    seepd_edge::pair(&edge_cfg, &ticket, "van").await.unwrap();
    hub.state.ingest_file(&source).await.unwrap();

    // Seep slowly until some progress is recorded, then stop mid-transfer.
    let started = Instant::now();
    let edge = RunningEdge::start(&edge_cfg);
    let status = wait_for(&edge_cfg, Duration::from_secs(30), |i| i.have > 0).await;
    let elapsed = started.elapsed().as_secs_f64();
    edge.stop().await;

    let partial = status.items[0].have;
    assert!(
        partial < data.len() as u64,
        "should not have finished at 1 Mbps"
    );
    assert!(partial >= 50_000, "transfer stalled: only {partial} bytes");
    // Burst (64 KiB) + rate * time, plus one chunk group of slack.
    let ceiling = 64.0 * 1024.0 + slow.bytes_per_sec() * elapsed + 16.0 * 1024.0;
    assert!(
        (partial as f64) <= ceiling,
        "cap exceeded: {partial} bytes in {elapsed:.1}s (ceiling {ceiling:.0})"
    );

    let after_stop = seepd_edge::status(&edge_cfg).unwrap();
    assert_eq!(after_stop.items[0].state, "seeping");

    // Restart fast; it must finish and produce identical bytes.
    edge_cfg.edge.max_rate = Rate(100_000_000);
    let edge = RunningEdge::start(&edge_cfg);
    let status = wait_for(&edge_cfg, Duration::from_secs(30), |i| {
        i.state == "complete"
    })
    .await;
    assert_eq!(
        std::fs::read(library_file(&status, "big.bin")).unwrap(),
        data
    );
    edge.stop().await;
    hub.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn unpaired_edge_gets_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let hub_cfg = config(&tmp.path().join("home"), Rate(0));
    let edge_cfg = config(&tmp.path().join("van"), Rate(100_000_000));
    let hub = RunningHub::start(&hub_cfg).await.unwrap();

    // A forged ticket: right hub address, wrong secret.
    let mut ticket = hub.state.create_pair_ticket().unwrap();
    ticket.secret = "0".repeat(32);
    let err = seepd_edge::pair(&edge_cfg, &ticket, "intruder")
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("invalid or expired"), "{err:#}");
    hub.shutdown().await.unwrap();
}
