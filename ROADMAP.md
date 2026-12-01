# Roadmap

Small, shippable milestones. Each one is useful on its own.

## M0: Skeleton
- Cargo workspace (crates per design doc), `seepd hub|edge|ctl` subcommands,
  TOML config, SQLite schema
- CI: fmt, clippy, test, cross-compile for x86_64/aarch64 Linux and Windows

## M1: Seep a file
- iroh endpoint on both sides, manual pairing by ticket
- Hub blob store + manifest feed
- Edge seeper with resume, hash verify, hard rate cap
- `seepd ctl add file <path>` on hub, file appears on edge
- **Proves the core: survives pulling the plug mid-transfer.**

## M2: Politeness
- Schedules, pause/resume
- Adaptive RTT-based yield
- Live rate/ETA in `seepd ctl status`

## M3: Edge UI + first media
- LAN web UI: library, player, queue, progress
- Transform profiles via ffmpeg
- Podcast (RSS) module
- Jellyfin module

## M3.5: Click-to-setup
- Hub setup wizard (tools check, sources, quality slider)
- Built-in tunnel + QR/short-code pairing
- Folder module
- Docker image (amd64 + arm64) + `compose.yaml`
- Unraid Community Applications template
- Windows `.msi` service + tray icon
- Linux `.deb` + systemd
- Encoder detection + hardware transcode (Quick Sync, NVENC, AMF)
- Raspberry Pi OS image for the edge

## M4: Tasks from the edge
- Queue tasks from edge UI / CLI, estimate before commit
- Recurring tasks (subscriptions)
- URL snapshot + search modules

## M5: Ecosystem
- External module exec protocol + SDK docs
- Integrations catalog: add-by-URL, one-click install, auto-update, sandbox
- Tier 2 platforms: macOS `.pkg` + menu bar app, TrueNAS, Synology
- Auto-update with rollback
- Plex, Subsonic/Navidrome, Audiobookshelf, Kiwix modules
- Dependency prefetch (npm, Go, pip), git mirrors

## Later
- Seep-up (edge to hub backups)
- Multiple edges per hub
- Starlink telemetry module
- Offline maps by location
