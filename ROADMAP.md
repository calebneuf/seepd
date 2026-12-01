# Roadmap

Small, shippable milestones. Each one is useful on its own.

## M0: Skeleton ✅
- Cargo workspace (crates per design doc), `seepd hub|edge|config` subcommands,
  TOML config, SQLite schema
- CI: fmt, clippy, test, cross-compile for x86_64/aarch64 Linux and Windows

## M1: Seep a file ✅
- iroh endpoint on both sides, manual pairing by ticket
- Hub blob store + manifest feed (long-poll)
- Edge seeper with resume, hash verify, hard rate cap (paced by the hub)
- `seepd hub add file <path>`, file appears in the edge library
- Tested: transfer stopped mid-way resumes and completes with identical bytes.

## M2: Politeness ✅
- Schedules (time-of-day windows), `seepd edge pause [2h]` / `resume`
- Adaptive RTT-based yield (LEDBAT-style), probing only while transferring
- Live rate, cap, RTT, and ETA in `seepd edge status`
- Tested: hard kill (`TerminateProcess` / SIGKILL) of the real binary
  mid-transfer, then recovery with identical bytes; 3% loss + 60 ms RTT
  through a UDP link simulator; back-off and recovery under injected delay.
- Still untested: a real Starlink link, the public relays, OS crash or
  power loss (the store re-verifies after an unclean boot, but no test
  covers it).

## M3: Edge UI + first media
- ✅ LAN web page (`seepd edge`, port 8791): library, player with seeking,
  progress, rate and ETA, pause/resume, pairing; works fully offline
- ✅ Outage detection in ~10 s (reply deadlines + heartbeat while
  transferring) instead of QUIC's ~30 s idle timeout
- Login for the page (it is LAN-open today)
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
