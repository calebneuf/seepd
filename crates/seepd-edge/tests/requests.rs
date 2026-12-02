//! End-to-end: browse the hub from the edge, queue picks, and watch them
//! arrive on the right shelf.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use common::config;
use seepd_core::Rate;
use seepd_core::module::FolderModule;
use seepd_edge::{HubLink, NewRequest, Queued};
use seepd_hub::RunningHub;

fn settle(path: &std::path::Path) {
    let old = std::time::SystemTime::now() - Duration::from_secs(600);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(old)
        .unwrap();
}

async fn eventually<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn pick(id: &str) -> NewRequest {
    NewRequest {
        module: "watch".into(),
        entry_id: id.into(),
        title: id.into(),
        kind: "video".into(),
        group: None,
        profile: None,
        estimate_bytes: Some(10),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn picks_from_the_edge_arrive_shelved() {
    let tmp = tempfile::tempdir().unwrap();
    let watch = tmp.path().join("share");
    std::fs::create_dir(&watch).unwrap();
    let file = watch.join("Demo.Show.S01E02.Pilot.mp4");
    std::fs::write(&file, b"pretend video").unwrap();
    settle(&file);

    let mut hub_cfg = config(&tmp.path().join("home"), Rate(0));
    hub_cfg
        .hub
        .modules
        .push(seepd_core::ModuleConfig::Folder(FolderModule {
            name: "watch".into(),
            path: watch.clone(),
            profile: None,
        }));
    let edge_cfg = config(&tmp.path().join("van"), Rate(100_000_000));
    let hub = RunningHub::start(&hub_cfg).await.unwrap();
    let ticket = hub.state.create_pair_ticket().unwrap();
    seepd_edge::pair(&edge_cfg, &ticket, "van").await.unwrap();

    // Picks made while the seeper is off wait in the outbox.
    let queued = seepd_edge::queue(&edge_cfg, &[pick("Demo.Show.S01E02.Pilot.mp4")]).unwrap();
    assert!(matches!(queued[0], Queued::Added(_)));
    let again = seepd_edge::queue(&edge_cfg, &[pick("Demo.Show.S01E02.Pilot.mp4")]).unwrap();
    assert!(matches!(again[0], Queued::Already(_)), "not queued twice");
    assert_eq!(
        seepd_edge::requests(&edge_cfg, 10).unwrap()[0].state,
        "queued"
    );

    let link = HubLink::new();
    assert!(
        link.browse(&edge_cfg, "watch", None, 10).await.is_err(),
        "offline"
    );
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let seeper = {
        let (cfg, link) = (edge_cfg.clone(), link.clone());
        tokio::spawn(async move {
            seepd_edge::run_with_link(&cfg, link, async {
                stopped.await.ok();
            })
            .await
        })
    };
    eventually("the link", || link.is_connected().then_some(())).await;

    // Browse through the seeper's connection, and keep the answer offline.
    let catalog = link.catalog(&edge_cfg).await.unwrap();
    assert_eq!(catalog.modules[0].name, "watch");
    assert!(catalog.profiles.iter().any(|p| p.kbps.is_some()));
    assert!(seepd_edge::cached_catalog(&edge_cfg).unwrap().is_some());
    let entries = link.browse(&edge_cfg, "watch", None, 10).await.unwrap();
    assert_eq!(entries[0].id, "Demo.Show.S01E02.Pilot.mp4");
    let (cached, _) = seepd_edge::cached_browse(&edge_cfg, "watch", None)
        .unwrap()
        .unwrap();
    assert_eq!(cached, entries);
    let err = link.browse(&edge_cfg, "nope", None, 10).await.unwrap_err();
    assert!(format!("{err:#}").contains("no module"), "{err:#}");

    // The outbox is delivered, the hub fetches, the item seeps down shelved.
    let entry = eventually("the item", || {
        seepd_edge::library(&edge_cfg)
            .unwrap()
            .into_iter()
            .find(|e| e.is_complete())
    })
    .await;
    assert_eq!(entry.meta.collection.as_deref(), Some("tv"));
    assert_eq!(entry.meta.series.as_deref(), Some("Demo Show"));
    assert_eq!((entry.meta.season, entry.meta.episode), (Some(1), Some(2)));

    // A pick the hub can't do is reported, not retried forever.
    seepd_edge::queue(
        &edge_cfg,
        &[NewRequest {
            module: "gone".into(),
            ..pick("x")
        }],
    )
    .unwrap();
    link.wake();
    let refused = eventually("a refusal", || {
        seepd_edge::requests(&edge_cfg, 10)
            .unwrap()
            .into_iter()
            .find(|r| r.module == "gone" && r.state == "refused")
    })
    .await;
    assert!(refused.error.unwrap().contains("gone"));
    let done = eventually("the hub's ready state", || {
        seepd_edge::requests(&edge_cfg, 10)
            .unwrap()
            .into_iter()
            .find(|r| r.module == "watch" && r.hub_state.as_deref() == Some("ready"))
    })
    .await;
    assert!(done.is_settled());
    assert_eq!(seepd_edge::forget_settled_requests(&edge_cfg).unwrap(), 2);

    // Playback memory.
    seepd_edge::save_progress(&edge_cfg, entry.id, 120.0, Some(1000.0)).unwrap();
    let p = seepd_edge::library(&edge_cfg).unwrap()[0]
        .playback
        .clone()
        .unwrap();
    assert_eq!(p.resume_at(), Some(120.0));
    seepd_edge::save_progress(&edge_cfg, entry.id, 990.0, Some(1000.0)).unwrap();
    let p = seepd_edge::library(&edge_cfg).unwrap()[0]
        .playback
        .clone()
        .unwrap();
    assert!(p.finished && p.resume_at().is_none());
    seepd_edge::set_watched(&edge_cfg, entry.id, false).unwrap();
    assert!(
        seepd_edge::library(&edge_cfg).unwrap()[0]
            .playback
            .is_none()
    );
    seepd_edge::save_progress(&edge_cfg, 9999, 1.0, None).unwrap();

    stop.send(()).ok();
    seeper.await.unwrap().unwrap();
    assert!(!link.is_connected(), "cleared when the seeper stops");
    hub.shutdown().await.unwrap();
}
