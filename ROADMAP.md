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

## M3: Edge UI + first media ✅
- ✅ LAN web page (`seepd edge`, port 8791): library, player with seeking,
  progress, rate and ETA, pause/resume, pairing; works fully offline
- ✅ Outage detection in ~10 s (reply deadlines + heartbeat while
  transferring) instead of QUIC's ~30 s idle timeout
- ✅ Module host: background tasks (`seepd hub add <module> <id>...`,
  `browse`, `modules`, `tasks`), three transports (service, exec, local)
- ✅ Transform profiles via ffmpeg (built-ins + `[hub.profile.*]`)
- ✅ Podcast (RSS/Atom), Plex, Jellyfin, TubeArchivist (read-only), folder
  modules, and the exec protocol v1 for user-installed adapters
- Tested: each service module against a mock server, the exec protocol with
  a real script, and a real ffmpeg transcode. Not yet tested against live
  Plex/Jellyfin/TubeArchivist servers.
- ✅ Login for the page: optional password (set from the page or
  `seepd edge password`), Argon2id hash, signed 30-day session cookie that
  survives restarts, cross-site POSTs refused, lockout after 10 wrong tries
- ✅ Browse and queue from the edge page (done in M4)

## M3.5: Click-to-setup
- Hub setup wizard (tools check, sources, quality slider)
- Built-in tunnel + QR/short-code pairing
- Docker image (amd64 + arm64) + `compose.yaml`
- Unraid Community Applications template
- Windows `.msi` service + tray icon
- Linux `.deb` + systemd
- Encoder detection + hardware transcode (Quick Sync, NVENC, AMF)
- Raspberry Pi OS image for the edge

## M4: Tasks from the edge (in progress)
- ✅ Control protocol carries `catalog`, `browse`, `submit` (idempotent by
  edge request ID), and `tasks`
- ✅ "Get more" on the edge page: browse the hub's modules through the link,
  pick with a quality choice, size and arrival estimate before committing;
  picks made offline wait on the edge and go out when the link returns
- ✅ Queue page: where each pick is (on the edge, on the hub, shrinking,
  seeping), with retry and remove
- ✅ Item metadata and covers from Plex, Jellyfin, TubeArchivist, podcasts,
  and exec adapters; name guessing for folders and files
- ✅ Library shelves in a sidebar (Movies, TV shows, Socials, Podcasts,
  Music, ...), series pages by season, "Continue watching" and "Up next"
- ✅ Player: resume where you left off (ask / always / never), progress
  shared across devices, autoplay next with countdown, skip buttons,
  speed, keyboard keys, mark watched
- ✅ Live rate in the corner of every page; a rate graph on the home page;
  arrival estimates from the recent average rate, with elapsed time per
  download and start estimates for waiting ones
- ✅ Storage: finished items are stored once (blob store keeps only what is
  arriving); delete from the page; delete automatically after watching
  (right away to a month after); Keep to exempt an item
- ✅ Plex libraries (Movies, TV Shows, Music) browsable as folders; module
  icons on "Get more"
- ✅ Plex-style video controls (seek with time tips, skip, volume, speed
  menu, next, picture in picture, full screen; fade while playing)
- ✅ Watched status back to Plex, Jellyfin, and TubeArchivist
  (`sync_watched`), queued on the edge so it survives outages
- ✅ Audiobookshelf (multi-file books joined into one), forecasts
  (Open-Meteo, refreshed on a timer), offline maps (Protomaps regions with a
  built-in viewer), Frigate (event digest and clips)
- ✅ Forecast pages with weather icons, hour strip, and range bars; optional
  NOAA aurora outlook (`aurora = true`)
- Tested: protocol and outbox end to end against a real hub (folder module),
  page rendering, grouping and estimate logic; by hand in a browser with a
  folder and an exec adapter. Not yet against live Plex/Jellyfin/TA.
- Queue from the CLI (`seepd edge get`)
- Cancel a task on the hub
- Recurring tasks (subscriptions)
- URL snapshot + search modules

## M5: Ecosystem
- Exec protocol SDK + example adapters (protocol v1 shipped in M3)
- Integrations catalog: add-by-URL, one-click install, auto-update, sandbox
- Tier 2 platforms: macOS `.pkg` + menu bar app, TrueNAS, Synology
- Auto-update with rollback
- Subsonic/Navidrome, Audiobookshelf, Kiwix modules
- Dependency prefetch (npm, Go, pip), git mirrors

## Later
- Seep-up (edge to hub backups)
- Multiple edges per hub
- Starlink telemetry module
- Offline maps by location
