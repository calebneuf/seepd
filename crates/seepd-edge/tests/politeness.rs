//! M2: pause, adaptive yield, and lossy links, end to end.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use common::{
    LinkSim, RunningEdge, config, ipv6_hub_config, library_file, test_bytes, wait_for,
    wait_for_status,
};
use seepd_core::Rate;
use seepd_hub::RunningHub;
use seepd_link::EndpointAddr;

#[tokio::test(flavor = "multi_thread")]
async fn pause_stops_transfer_and_resume_finishes_it() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = RunningHub::start(&config(&tmp.path().join("home"), Rate(0)))
        .await
        .unwrap();
    let mut edge_cfg = config(&tmp.path().join("van"), Rate(2_000_000));
    edge_cfg.edge.adaptive.enabled = false;

    let data = test_bytes(1_500_000);
    let source = tmp.path().join("show.webm");
    std::fs::write(&source, &data).unwrap();
    let ticket = hub.state.create_pair_ticket().unwrap();
    seepd_edge::pair(&edge_cfg, &ticket, "van").await.unwrap();
    hub.state.ingest_file(&source).await.unwrap();

    let edge = RunningEdge::start(&edge_cfg);
    wait_for(&edge_cfg, Duration::from_secs(20), |i| i.have > 0).await;

    seepd_edge::pause(&edge_cfg, None).unwrap();
    let status = wait_for_status(&edge_cfg, Duration::from_secs(10), |s| {
        s.link
            .as_ref()
            .is_some_and(|l| l.state == "paused" && l.rate_bps == 0)
    })
    .await;
    assert!(status.paused_until.is_some());
    // Let in-flight chunks drain and the next progress write land.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let held = seepd_edge::status(&edge_cfg).unwrap().items[0].have;
    tokio::time::sleep(Duration::from_secs(4)).await;
    let later = seepd_edge::status(&edge_cfg).unwrap().items[0].have;
    assert!(
        held < data.len() as u64,
        "finished before the pause took hold"
    );
    assert_eq!(held, later, "bytes kept arriving while paused");

    seepd_edge::resume(&edge_cfg).unwrap();
    let status = wait_for(&edge_cfg, Duration::from_secs(30), |i| {
        i.state == "complete"
    })
    .await;
    assert_eq!(
        std::fs::read(library_file(&status, "show.webm")).unwrap(),
        data
    );
    edge.stop().await;
    hub.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn adaptive_backs_off_when_delay_rises() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = RunningHub::start(&ipv6_hub_config(&tmp.path().join("home")))
        .await
        .unwrap();
    let ceiling = Rate(4_000_000);
    let edge_cfg = config(&tmp.path().join("van"), ceiling);

    let mut ticket = hub.state.create_pair_ticket().unwrap();
    let hub_ip = *ticket.hub.ip_addrs().next().unwrap();
    let sim = LinkSim::start(hub_ip).await;
    ticket.hub = EndpointAddr::new(ticket.hub.id).with_ip_addr(sim.addr);
    seepd_edge::pair(&edge_cfg, &ticket, "van").await.unwrap();

    // Big enough to still be transferring throughout the test.
    let source = tmp.path().join("long.bin");
    std::fs::write(&source, test_bytes(20_000_000)).unwrap();
    hub.state.ingest_file(&source).await.unwrap();

    let edge = RunningEdge::start(&edge_cfg);
    // Quiet link: the controller climbs to the cap.
    let fresh = |s: &seepd_edge::EdgeStatus| s.link.clone().filter(|l| l.is_fresh(s.now));
    wait_for_status(&edge_cfg, Duration::from_secs(30), |s| {
        fresh(s).is_some_and(|l| l.state == "seeping" && l.rate_bps == ceiling.0)
    })
    .await;

    // The van's other traffic shows up as +300 ms of round trip.
    sim.set_delay(Duration::from_millis(150));
    let started = Instant::now();
    let status = wait_for_status(&edge_cfg, Duration::from_secs(20), |s| {
        fresh(s).is_some_and(|l| l.rate_bps < ceiling.0 / 3)
    })
    .await;
    let link = status.link.unwrap();
    assert!(
        link.rtt_ms.unwrap() >= 300,
        "probe did not see the delay: {link:?}"
    );
    eprintln!(
        "backed off to {} in {:.1}s",
        link.rate_bps,
        started.elapsed().as_secs_f64()
    );

    // Delay goes away: it climbs back.
    sim.set_delay(Duration::ZERO);
    wait_for_status(&edge_cfg, Duration::from_secs(40), |s| {
        fresh(s).is_some_and(|l| l.rate_bps == ceiling.0)
    })
    .await;

    edge.stop().await;
    hub.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_lossy_high_latency_link() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = RunningHub::start(&ipv6_hub_config(&tmp.path().join("home")))
        .await
        .unwrap();
    let mut edge_cfg = config(&tmp.path().join("van"), Rate(20_000_000));
    edge_cfg.edge.adaptive.enabled = false;

    let mut ticket = hub.state.create_pair_ticket().unwrap();
    let hub_ip = *ticket.hub.ip_addrs().next().unwrap();
    let sim = LinkSim::start(hub_ip).await;
    // Starlink-ish: 30 ms each way, 3% loss each way.
    sim.set_delay(Duration::from_millis(30));
    sim.set_loss_per_mille(30);
    ticket.hub = EndpointAddr::new(ticket.hub.id).with_ip_addr(sim.addr);
    seepd_edge::pair(&edge_cfg, &ticket, "van").await.unwrap();

    let data = test_bytes(800_000);
    let source = tmp.path().join("lossy.bin");
    std::fs::write(&source, &data).unwrap();
    hub.state.ingest_file(&source).await.unwrap();

    let edge = RunningEdge::start(&edge_cfg);
    let status = wait_for(&edge_cfg, Duration::from_secs(60), |i| {
        i.state == "complete"
    })
    .await;
    assert_eq!(
        std::fs::read(library_file(&status, "lossy.bin")).unwrap(),
        data
    );
    // 800 kB in ~1.2 kB datagrams: the bulk must have crossed the simulator.
    assert!(sim.forwarded() > 500, "bypassed the simulated link");
    edge.stop().await;
    hub.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn outage_is_reported_then_recovered_from() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = RunningHub::start(&ipv6_hub_config(&tmp.path().join("home")))
        .await
        .unwrap();
    let mut edge_cfg = config(&tmp.path().join("van"), Rate(1_000_000));
    edge_cfg.edge.adaptive.enabled = false;

    let mut ticket = hub.state.create_pair_ticket().unwrap();
    let hub_ip = *ticket.hub.ip_addrs().next().unwrap();
    let sim = LinkSim::start(hub_ip).await;
    ticket.hub = EndpointAddr::new(ticket.hub.id).with_ip_addr(sim.addr);
    seepd_edge::pair(&edge_cfg, &ticket, "van").await.unwrap();

    let data = test_bytes(1_000_000);
    let source = tmp.path().join("film.bin");
    std::fs::write(&source, &data).unwrap();
    hub.state.ingest_file(&source).await.unwrap();

    let edge = RunningEdge::start(&edge_cfg);
    wait_for(&edge_cfg, Duration::from_secs(20), |i| i.have > 0).await;

    // The dish loses the sky: every packet dropped.
    sim.set_loss_per_mille(1000);
    let started = Instant::now();
    let status = wait_for_status(&edge_cfg, Duration::from_secs(40), |s| {
        s.link
            .as_ref()
            .is_some_and(|l| l.is_fresh(s.now) && l.state == "offline")
    })
    .await;
    let noticed = started.elapsed();
    eprintln!("outage noticed after {:.1}s", noticed.as_secs_f64());
    // Reply deadline (10 s) plus one probe interval, with slack: well under
    // QUIC's ~30 s idle timeout.
    assert!(noticed < Duration::from_secs(20), "took {noticed:?}");
    assert!(status.link.unwrap().error.is_some());

    // Sky is back.
    sim.set_loss_per_mille(0);
    let status = wait_for(&edge_cfg, Duration::from_secs(90), |i| {
        i.state == "complete"
    })
    .await;
    assert_eq!(
        std::fs::read(library_file(&status, "film.bin")).unwrap(),
        data
    );
    edge.stop().await;
    hub.shutdown().await.unwrap();
}
