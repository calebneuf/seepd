//! Shared helpers for end-to-end tests.

#![allow(dead_code, clippy::unwrap_used)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use seepd_core::{Config, HumanDuration, LinkMode, Rate};
use seepd_edge::{EdgeStatus, ItemStatus};
use tokio::net::UdpSocket;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// A hub config bound to IPv6 loopback only; see [`LinkSim`].
pub fn ipv6_hub_config(root: &Path) -> Config {
    let mut config = config(root, Rate(0));
    config.link.bind = Some("[::1]:0".parse().unwrap());
    config
}

pub fn config(root: &Path, max_rate: Rate) -> Config {
    let mut config = Config::default();
    config.general.data_dir = root.to_path_buf();
    config.link.mode = LinkMode::Direct;
    config.link.bind = Some("127.0.0.1:0".parse().unwrap());
    config.hub.api_listen = "127.0.0.1:0".parse().unwrap();
    config.edge.max_rate = max_rate;
    // Fast governor so tests react in well under a second.
    config.edge.adaptive.probe_every = HumanDuration(Duration::from_millis(200));
    config
}

/// Deterministic, non-repeating-ish test data.
pub fn test_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + i / 251) % 251) as u8).collect()
}

pub struct RunningEdge {
    stop: oneshot::Sender<()>,
    task: JoinHandle<anyhow::Result<()>>,
}

impl RunningEdge {
    pub fn start(config: &Config) -> Self {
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

    pub async fn stop(self) {
        self.stop.send(()).ok();
        self.task.await.unwrap().unwrap();
    }
}

/// Polls edge status until the newest item satisfies `done`.
pub async fn wait_for(
    config: &Config,
    timeout: Duration,
    mut done: impl FnMut(&ItemStatus) -> bool,
) -> EdgeStatus {
    wait_for_status(config, timeout, |s| s.items.first().is_some_and(&mut done)).await
}

/// Polls edge status until `done` holds.
pub async fn wait_for_status(
    config: &Config,
    timeout: Duration,
    mut done: impl FnMut(&EdgeStatus) -> bool,
) -> EdgeStatus {
    let deadline = Instant::now() + timeout;
    loop {
        let status = seepd_edge::status(config).unwrap();
        if done(&status) {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "timed out; last status: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub fn library_file(status: &EdgeStatus, name: &str) -> PathBuf {
    status
        .library
        .join(status.items[0].id.to_string())
        .join(name)
}

/// A UDP relay between one client and one upstream, with adjustable one-way
/// delay and loss in both directions. Stands in for a satellite link.
pub struct LinkSim {
    pub addr: SocketAddr,
    delay_ms: Arc<AtomicU64>,
    loss_per_mille: Arc<AtomicU32>,
    forwarded: Arc<AtomicU64>,
    tasks: Vec<JoinHandle<()>>,
}

impl LinkSim {
    pub async fn start(upstream: SocketAddr) -> Self {
        let front = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        // Same family as upstream. Tests put the hub on IPv6 and the edge on
        // IPv4 so the proxy is the only route: otherwise iroh hole-punches
        // straight to the hub and bypasses the simulated link.
        let back_bind = if upstream.is_ipv6() {
            "[::1]:0"
        } else {
            "127.0.0.1:0"
        };
        let back = Arc::new(UdpSocket::bind(back_bind).await.unwrap());
        let addr = front.local_addr().unwrap();
        let delay_ms = Arc::new(AtomicU64::new(0));
        let loss_per_mille = Arc::new(AtomicU32::new(0));
        let client: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
        let forwarded = Arc::new(AtomicU64::new(0));

        // Cheap deterministic PRNG shared by both directions.
        let rng = Arc::new(AtomicU64::new(0x2545_F491_4F6C_DD1D));
        let dropped = {
            let rng = rng.clone();
            let loss = loss_per_mille.clone();
            move || {
                let mut x = rng.load(Ordering::Relaxed);
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                rng.store(x, Ordering::Relaxed);
                (x % 1000) < u64::from(loss.load(Ordering::Relaxed))
            }
        };

        let up = {
            let (front, back, client, delay, dropped) = (
                front.clone(),
                back.clone(),
                client.clone(),
                delay_ms.clone(),
                dropped.clone(),
            );
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65_536];
                while let Ok((n, from)) = front.recv_from(&mut buf).await {
                    *client.lock().unwrap() = Some(from);
                    if dropped() {
                        continue;
                    }
                    let packet = buf[..n].to_vec();
                    let back = back.clone();
                    let wait = Duration::from_millis(delay.load(Ordering::Relaxed));
                    tokio::spawn(async move {
                        tokio::time::sleep(wait).await;
                        back.send_to(&packet, upstream).await.ok();
                    });
                }
            })
        };
        let down = {
            let (front, back, client, delay, forwarded) = (
                front.clone(),
                back.clone(),
                client.clone(),
                delay_ms.clone(),
                forwarded.clone(),
            );
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65_536];
                while let Ok((n, _)) = back.recv_from(&mut buf).await {
                    let Some(to) = *client.lock().unwrap() else {
                        continue;
                    };
                    if dropped() {
                        continue;
                    }
                    forwarded.fetch_add(1, Ordering::Relaxed);
                    let packet = buf[..n].to_vec();
                    let front = front.clone();
                    let wait = Duration::from_millis(delay.load(Ordering::Relaxed));
                    tokio::spawn(async move {
                        tokio::time::sleep(wait).await;
                        front.send_to(&packet, to).await.ok();
                    });
                }
            })
        };
        Self {
            addr,
            delay_ms,
            loss_per_mille,
            forwarded,
            tasks: vec![up, down],
        }
    }

    /// One-way delay added in each direction.
    pub fn set_delay(&self, delay: Duration) {
        self.delay_ms
            .store(delay.as_millis() as u64, Ordering::Relaxed);
    }

    /// Packets delivered hub → edge so far: proof traffic used the simulator.
    pub fn forwarded(&self) -> u64 {
        self.forwarded.load(Ordering::Relaxed)
    }

    /// Fraction of packets dropped in each direction, in 1/1000ths.
    pub fn set_loss_per_mille(&self, loss: u32) {
        self.loss_per_mille.store(loss, Ordering::Relaxed);
    }
}

impl Drop for LinkSim {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
