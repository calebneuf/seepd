//! The real binary, killed without warning mid-transfer, must recover.
//!
//! `Child::kill` is SIGKILL on Unix and TerminateProcess on Windows: no
//! destructors, no flushes. This is the closest a test gets to pulling the
//! van's power.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use seepd_core::{Config, HumanDuration, LinkMode, Rate};
use seepd_edge::ItemStatus;
use seepd_hub::RunningHub;

fn config(root: &Path, max_rate: Rate) -> Config {
    let mut config = Config::default();
    config.general.data_dir = root.to_path_buf();
    config.link.mode = LinkMode::Direct;
    config.link.bind = Some("127.0.0.1:0".parse().unwrap());
    config.hub.api_listen = "127.0.0.1:0".parse().unwrap();
    config.edge.max_rate = max_rate;
    config.edge.adaptive.enabled = false;
    config.edge.ui.enabled = false;
    config.edge.adaptive.probe_every = HumanDuration(Duration::from_millis(200));
    config
}

fn spawn_edge(config_path: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_seepd"))
        .arg("--config")
        .arg(config_path)
        .arg("edge")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

async fn wait_for(
    config: &Config,
    timeout: Duration,
    done: impl Fn(&ItemStatus) -> bool,
) -> ItemStatus {
    let deadline = Instant::now() + timeout;
    loop {
        let status = seepd_edge::status(config).unwrap();
        if let Some(item) = status.items.first().filter(|i| done(i)) {
            return item.clone();
        }
        assert!(Instant::now() < deadline, "timed out: {status:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn edge_recovers_from_hard_kill_mid_transfer() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = RunningHub::start(&config(&tmp.path().join("home"), Rate(0)))
        .await
        .unwrap();

    let data: Vec<u8> = (0..1_500_000u32).map(|i| (i % 253) as u8).collect();
    let source = tmp.path().join("film.mkv");
    std::fs::write(&source, &data).unwrap();

    let mut edge_cfg = config(&tmp.path().join("van"), Rate(1_000_000));
    let cfg_path = tmp.path().join("edge.toml");
    std::fs::write(&cfg_path, edge_cfg.to_toml_string().unwrap()).unwrap();
    let ticket = hub.state.create_pair_ticket().unwrap();
    seepd_edge::pair(&edge_cfg, &ticket, "van").await.unwrap();
    hub.state.ingest_file(&source).await.unwrap();

    let mut edge = spawn_edge(&cfg_path);
    let partial = wait_for(&edge_cfg, Duration::from_secs(30), |i| i.have > 0).await;
    // Let it get properly mid-write, then pull the plug.
    tokio::time::sleep(Duration::from_millis(700)).await;
    edge.kill().unwrap();
    edge.wait().unwrap();

    let after_kill = seepd_edge::status(&edge_cfg).unwrap().items[0].clone();
    assert_eq!(after_kill.state, "seeping");
    assert!(after_kill.have >= partial.have);
    assert!(
        after_kill.have < data.len() as u64,
        "finished before the kill"
    );

    // Power back on, at full speed.
    edge_cfg.edge.max_rate = Rate(100_000_000);
    std::fs::write(&cfg_path, edge_cfg.to_toml_string().unwrap()).unwrap();
    let mut edge = spawn_edge(&cfg_path);
    let done = wait_for(&edge_cfg, Duration::from_secs(30), |i| {
        i.state == "complete"
    })
    .await;
    edge.kill().unwrap();
    edge.wait().unwrap();

    let file = seepd_edge::status(&edge_cfg)
        .unwrap()
        .library
        .join(done.id.to_string())
        .join("film.mkv");
    assert_eq!(std::fs::read(file).unwrap(), data);
    hub.shutdown().await.unwrap();
}
