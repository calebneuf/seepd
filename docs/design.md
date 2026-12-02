# seepd design

Status: draft. Decisions marked **(open)** still need a call.

## 1. Goals

1. Make a slow link (~500 kbps, high latency, frequent dropouts) feel rich by
   **prefetching** content instead of streaming it.
2. **Never get in the way** of interactive use (SSH, git, video calls). seepd
   uses spare bandwidth only.
3. Run on cheap hardware at the edge (Raspberry Pi 4/5, 1-2 GB RAM, USB SSD).
4. Be **boring to operate**: one binary per role, one config file, SQLite,
   no required cloud services.
5. Be **modular**: content sources are plugins; the core knows nothing about
   any specific platform.
6. **Click-to-setup**: install, open a browser, follow a wizard, done. No
   config file editing, no terminal required (but both stay available).

### Non-goals

- Real-time streaming over the slow link.
- Multi-user / shared hosting. One owner, their own hub, their own edge(s).
- Circumventing DRM, paywalls, or access controls. See
  [legal-posture.md](legal-posture.md).

## 2. Bandwidth math

| Link | Per hour | Per day (100%) | Per day (60% spare) |
|------|---------:|---------------:|--------------------:|
| 500 kbps | 225 MB | 5.4 GB | ~3.2 GB |

What fits in ~3.2 GB/day:

| Content | Encoding target | Size per hour | Hours/day |
|---------|-----------------|--------------:|----------:|
| Video, 480p | AV1 ~220 kbps + Opus 48 kbps | ~120 MB | ~26 |
| Video, 720p | AV1 ~450 kbps + Opus 64 kbps | ~230 MB | ~14 |
| Talk/lecture video | AV1 ~120 kbps + Opus 32 kbps | ~70 MB | ~45 |
| Podcast (speech) | Opus 24-32 kbps mono | ~14 MB | ~230 |
| Music | Opus 96 kbps | ~43 MB | ~75 |
| Article (text + small images) | HTML, AVIF/WebP images | ~50-300 KB each | thousands |

Takeaway: even a modest spare-bandwidth budget is plenty for daily viewing.
The hard parts are **scheduling and politeness**, not raw capacity.

## 3. Architecture

Two roles, one codebase:

```
seepd hub    # fast-link machine: runs modules, transcodes, stores blobs
seepd edge   # slow-link machine: pulls blobs, serves local UI
seepd hub add|pair|status    # talk to the running hub (local API)
seepd edge pair|status       # pair once; read seep progress
```

### 3.1 Hub

- **Task queue**: requests from edges (or from the hub's own schedules).
- **Source modules**: discover items and fetch originals (section 5).
- **Transform pipeline**: per-item *profile* that turns an original into a
  small artifact: `video-480p-av1`, `audio-speech`, `article-readable`,
  `passthrough`, etc. Shells out to `ffmpeg`, `cwebp`/`avifenc`, etc.
- **Blob store**: finished artifacts stored as BLAKE3-addressed blobs
  (`iroh-blobs`). Identical content is stored and sent once.
- **Manifest feed**: an append-only log of "item X is ready, here are its
  blobs". Edges read it with a cursor.

### 3.2 Edge

- **Seeper**: pulls manifests, then blobs, in priority order, through a
  rate controller (section 4). Every byte range is hash-verified; partial items
  resume after any outage or reboot.
- **Library**: assembled files on disk in a plain, human-browsable layout
  that Jellyfin/Kodi can also index if you prefer their players.
- **Storage**: a finished item lives once, as its library folder; the blob
  store only holds bytes of items still arriving (its garbage collector
  protects exactly those, so resume stays verified). Items can be deleted
  from the page, or automatically a chosen time after being watched; items
  marked Keep are never deleted automatically. Planned: a disk quota that
  evicts the oldest watched items when space runs out.
- **Web UI (LAN only)**: browse, play (native `<video>`/`<audio>`), read,
  see seep progress and ETA, pause, pair. Built in M3: served by `seepd edge`
  on port 8791, everything embedded in the binary. It only goes through
  `seepd-edge`'s public functions (the database), never the seeper's
  internals, so a page bug cannot stall a transfer. It re-fetches a fragment
  every 3 s and patches the page in place, so taps are never lost to a
  refresh. Optional password: until one is set the page is open to the LAN
  (it says so and offers to set one); after, every device logs in. The hash
  (Argon2id) and a session key live in the edge database; a session cookie
  is an expiry plus a BLAKE3 MAC under that key, so logins survive power
  cuts and changing the password logs everyone out. `SameSite=Strict` plus
  an `Origin` check stop other sites from driving the page.
  Since M4 the page also browses the hub and queues tasks ("Get more"),
  shelves the library by metadata in a sidebar (movies, TV, socials, ...),
  and remembers playback position per item. Browsing is the one exception
  to "database only": it borrows the seeper's open control connection
  through a shared handle, one small request per QUIC stream, never the
  blob connection. Picks themselves go into an outbox table that the seeper
  delivers, so they survive outages and restarts.

### 3.3 Link

Built on **iroh** (Rust, QUIC-based peer-to-peer):

- **Dial by key, not by IP.** Each hub and edge has an Ed25519 node ID.
  iroh does NAT hole-punching and falls back to an encrypted relay when a
  direct path is impossible (e.g. CGNAT on both ends). Relays can be
  self-hosted; they only ever see encrypted traffic.
- **Encrypted and authenticated by default** (QUIC + TLS 1.3 bound to node
  keys). The hub only accepts node IDs it has paired with. No separate VPN
  required; it also runs fine over an existing Tailscale/WireGuard network.
- **QUIC suits satellite links**: no head-of-line blocking, connection
  migration when the IP changes, and a pluggable congestion controller
  (section 4).
- **Pull only.** The edge initiates every connection.
- **Data plane: `iroh-blobs`.** Content-addressed by BLAKE3 with verified
  streaming: every received range is checked against the hash before it is
  written, and transfers resume from the last verified byte after any outage.
  A finished artifact is a blob; a multi-file item is a collection of blobs.
- **Control plane:** a small versioned RPC (serde-encoded) on its own QUIC
  ALPN, for tasks, feed, and status.

**Risk:** iroh-blobs 0.10x describes itself as not yet production quality.
seepd pins exact minor versions (iroh 1.5, iroh-blobs 0.105) and keeps them
behind `seepd-link` and two small edge/hub modules, so the rest of the code never
touches iroh directly and an upgrade stays contained.

### 3.4 Control protocol

Edge → hub over `seepd/control/1`: one JSON request and one JSON reply per
QUIC stream (implemented in M1):

```
pair      {secret, name}             -> ok        only request allowed before pairing
set_rate  {rate}                     -> ok        hub paces this edge's blobs at `rate`
feed      {after, limit, wait_secs}  -> feed {manifests}   long-poll, max 25 s

Manifest = {cursor, item_id, title, kind, blobs: [{role, name, hash, size}]}
```

Added in M4:

```
catalog                              -> catalog {modules, profiles}
watched   {item_id, watched}         -> ok        passed to the source if sync_watched
browse    {module, query, limit}     -> entries [Entry]       up to ~2 min
submit    {request, spec}            -> submitted {task_ids}  idempotent per (edge, request)
tasks     {ids}                      -> tasks [TaskInfo]

Manifest.meta = {collection, series, season, episode, name, year, date,
                 duration_secs, summary}            all optional
```

A cover image rides along as a second blob with role `cover`. The edge
estimates size before submitting from `duration_secs` and the profile's
`kbps`. Planned: cancel. Bytes are always fetched separately through
`iroh-blobs` by hash.

The hub also serves a **local** JSON API (`127.0.0.1:8790` by default) used by
`seepd hub add|pair|status`, and later the web UI. It has no authentication
yet, which is why it binds to loopback.

Metadata and thumbnails are fetched first and are tiny, so the edge UI can
show "coming soon" items long before their bytes arrive.

## 4. Politeness: the rate controller

Three layers, cheapest first:

1. **Hard cap**: token bucket, e.g. `max_rate = 350kbps`. Always on.
   Enforced by the **hub**: the edge announces its rate, and the hub waits on
   that edge's bucket before sending each ~16 KiB chunk group. Pacing at the
   sender keeps the dish's queue short; pausing at the receiver could not.
2. **Schedules**: time-of-day windows in local time; first match wins,
   `max_rate` applies outside them, and `0bps` pauses:

   ```toml
   [[edge.schedule]]
   from = "23:00"
   to = "07:00"          # wraps past midnight
   max_rate = "450kbps"

   [[edge.schedule]]
   from = "09:00"
   to = "17:00"
   max_rate = "0bps"     # work hours: nothing
   ```
3. **Adaptive yield (LEDBAT-style, RFC 6817 ideas)**: when RTT climbs above
   the idle baseline, someone else is using the link and queues are filling,
   so seepd backs off fast. When RTT falls back, it ramps up slowly. Result:
   your SSH session stays snappy and seepd soaks up whatever is left.

   As built (M2): the edge's **governor** sends a tiny `ping` every
   `probe_every` (2 s) *only while transferring*. Base RTT is the minimum
   over 5 minutes; queueing delay = min(last two RTTs) − base (the pair
   filters Starlink handover spikes). Over `target_delay` (100 ms): rate ×0.7,
   at most once a second. Under it: +5% of the cap per probe, scaled by
   headroom. Floor 5% of the cap so probing never stops. Starts at 50%.
   The result goes to the hub as `set_rate`. Tested end to end through a
   UDP link simulator: +300 ms RTT cut 4 Mbps to under 1 Mbps in ~5 s, and
   the rate recovered when the delay cleared.

   Possible later step: move this into a custom QUIC congestion controller
   (iroh's QUIC stack allows one) to react per packet instead of per probe.

Manual controls: `seepd edge pause [2h]` and `seepd edge resume`, taking
effect within one governor tick. `seepd edge status` shows the live rate,
cap, RTT, and ETA.

Optional **Starlink telemetry** module: the dish exposes local stats
(throughput, outages, obstruction). If available, seepd can pause during
outages instead of burning retries. Unofficial interface, so it is optional
and isolated.

## 5. Modules

A module is anything that can **discover** items and **fetch** originals on
the hub. Three kinds:

- **Built-in (Rust)**: generic, clearly lawful sources maintained in this repo.
- **Folder**: watches a directory; any new, stable file becomes an item.
  This is the simplest way to plug in existing tools: run any download
  manager, subscription archiver, or media automation app on the hub, point
  it at a folder, and seepd seeps whatever lands there. seepd needs zero
  knowledge of where the files came from.
- **External (exec protocol)**: any executable that speaks a small JSON
  protocol on stdin/stdout, or a plain CLI tool described by an integration
  manifest (section 8.3). Lives outside this repo, installed by the user.
  This keeps platform-specific code out of the core project (see
  [legal-posture.md](legal-posture.md)) and lets third-party tools update on
  their own schedule.

```rust
#[async_trait]
pub trait Module: Send + Sync {
    fn name(&self) -> &str;
    /// Optional; runs on a schedule to find new items.
    async fn discover(&self, cfg: &ModuleConfig) -> Result<Vec<Item>>;
    /// Fetch one item's original into `dst`.
    async fn fetch(&self, item: &Item, dst: &Path) -> Result<Original>;
}
```

As built (M3): modules live in `seepd-modules` as an enum (no trait objects
needed yet) with `list(query, limit)` for browsing and `fetch(id, dir)`.
Each has a transport: **service** (HTTP to another app: `plex`, `jellyfin`,
`tubearchivist`, `podcast`), **exec** (`exec`, protocol v1), or **local**
(`folder`). The hub runs each added item as a background task: fetch →
ffmpeg profile → publish. Config and the exec protocol are in
[modules.md](modules.md).

### 5.1 Candidate modules

Media (from servers **you** run):
- **Jellyfin**: browse your libraries, queue items/series; "next episodes"
  auto-queue.
- **Plex**: same, via your own server's API and your token.
- **Subsonic/Navidrome**: music, playlists, starred albums.
- **Audiobookshelf**: audiobooks and podcasts already in your library.

Feeds (public, published for syndication):
- **Podcasts**: any RSS feed; re-encode to speech-optimized Opus.
- **Video feeds**: many video platforms publish per-channel RSS/Atom feeds.
  The module discovers new entries; *fetching* is delegated to an
  external integration the user installs from a catalog. This is how a
  "subscriptions" view works without the core shipping a platform downloader.
  Alternatively, run an existing self-hosted subscription manager and use the
  Folder module.
- **RSS/Atom news**: full-text extraction to clean, readable HTML.

Web:
- **Search**: hub runs the query (e.g. against a self-hosted SearXNG), fetches
  top results, strips them to readable text, ships a ~100 KB bundle. "Search
  that seeps."
- **Read later / URL snapshot**: send a URL, get a single-file readable page.
- **Docs mirrors**: offline language/framework docs (DevDocs-style bundles).
- **Kiwix ZIM**: Wikipedia, Stack Exchange, Wiktionary, etc. Huge, but seeps
  over weeks and then updates rarely.

For coding on a slow link:
- **Dependency prefetch**: send a lockfile (`package-lock.json`, `go.sum`,
  `Cargo.lock`, `requirements.txt`); the hub resolves and bundles packages;
  the edge serves a local npm/pip/Go/cargo proxy cache.
- **Git mirrors**: hub fetches upstream repos and ships incremental
  `git bundle`s; edge exposes them as read-only remotes.
- **Container images**: pre-pull images on the hub, ship layers (layers are
  already content-addressed, so they dedupe naturally).
- **Model weights**: local LLM/AI weights, seeped over days.

Van life:
- **Maps**: offline OSM extracts for the region you are in / heading to.
- **Weather**: tiny forecast bundles on a schedule.

Upstream (edge to hub, "seep-up"):
- **Backup**: photos/video from the van seep **up** to the hub at low
  priority. Same blob/manifest machinery, reversed.

### 5.2 Profiles

Profiles are declarative so users can tune size vs quality:

```toml
[profile.video-480p]
container = "webm"
video = { codec = "av1", height = 480, bitrate = "220k", preset = 6 }
audio = { codec = "opus", bitrate = "48k", channels = 2 }

[profile.audio-speech]
container = "ogg"
audio = { codec = "opus", bitrate = "28k", channels = 1 }
```

Playback note: AV1 decoding happens on the **viewing device** (laptop,
phone, TV browser), not the Pi. Older devices may need an H.264 profile,
at roughly 2x the size.

## 6. Tasks

A task is the unit you hand to seepd:

```
seepd hub add jellyfin "Series Name" --profile video-480p --next 3
seepd hub add podcast https://example.org/feed.xml --keep 10
seepd hub add url https://example.org/article --profile article-readable
seepd hub add search "golang context cancellation" --results 8
```

Fields: `module`, `args`, `profile`, `priority` (0-9), `budget` (max bytes),
`deadline` (optional, used for ordering), `recurring` (cron-like, for
subscriptions).

Before any heavy work, the hub returns an **estimate** (size + ETA at current
seep rate), so you can drop the profile or cancel before wasting bandwidth.

## 7. Tech choices

| Area | Choice | Why |
|------|--------|-----|
| Language | Rust (stable, 2024 edition) | Low RAM on a Pi, no GC pauses, strong types for a long-running daemon |
| Async runtime | `tokio` | De facto standard |
| Link + transfer | `iroh` + `iroh-blobs` | QUIC, NAT traversal, BLAKE3-verified resumable transfer (section 3.3) |
| Web UI / local API | `axum` + server-rendered templates (`askama`) + ~60 lines of plain JS | Works fully offline (no fonts, CDN, or framework), no JS build step |
| Storage | SQLite via `rusqlite` (bundled) | No server, robust, single file |
| Hashing | `blake3` | Fast on ARM, content addressing |
| Transcode | ffmpeg (external process) | Best-in-class; not linked, not bundled |
| Config | TOML via `serde` | Human-editable |
| CLI | `clap` | Standard |
| Logging | `tracing` | Structured logs, spans per task |
| Windows service / tray | `windows-service`, `tray-icon` | Native service + tray |
| Cross-compile | `cargo-zigbuild` / `cross` | x86_64 + aarch64 Linux, Windows |

Speed note: the bottleneck is ffmpeg and the 500 kbps link, not the
language. Rust's real wins here are small memory use on the edge, reliability
of a daemon that runs for months, and a single static binary.

Workspace layout:

```
crates/
  seepd-core/      # types, task model, profiles, manifest logic (no I/O policy)
  seepd-db/        # SQLite open + append-only migrations
  seepd-link/      # iroh endpoint, pairing, rate controller
  seepd-hub/       # task queue, module host, transcode pipeline
  seepd-edge/      # seeper, library, eviction
  seepd-web/       # axum UI shared by hub and edge
  seepd-modules/   # built-in modules (folder, podcast, jellyfin, ...)
  seepd/           # the binary: `seepd hub|edge|config`
```

`seepd-core` must never depend on a module crate. Crates are added when the
milestone that needs them lands; `seepd-web` has the edge page only.

## 8. Setup and operations

Target: a non-technical user gets from download to "first video seeping" in
about 10 minutes, without touching a terminal.

### 8.1 Installing the hub

The hub is usually a home PC, mini PC, or NAS. Each package installs seepd
as a **background service** that starts on boot.

**Tier 1** (supported from first release, tested in CI):

| Platform | Package | Runs as |
|----------|---------|---------|
| Unraid | Community Applications template (Docker) | container |
| Windows 10/11 | `.msi` (also `winget`) | Windows service + tray icon |
| Linux | Docker image + `compose.yaml`, `.deb`, static binary | container or systemd service |

**Tier 2** (community / later): macOS `.pkg`, TrueNAS app, `.rpm`, Synology.

All container platforms share **one image** (`linux/amd64` + `linux/arm64`),
so Unraid, plain Docker, and other NAS templates stay in sync.

#### Unraid specifics

Install = Apps tab, search "seepd", click Install, click Apply. The template
pre-fills:

| Setting | Default | Notes |
|---------|---------|-------|
| WebUI | `http://[IP]:[PORT:8790]` | Unraid's "WebUI" menu item opens the wizard |
| Config | `/mnt/user/appdata/seepd` → `/config` | DB, config, tools, tunnel state |
| Chunk store | `/mnt/user/appdata/seepd/store` → `/store` | can be moved to a cache pool share |
| Media (optional) | `/mnt/user/` → `/media` **read-only** | lets the Folder module see shares |
| Watch folder | `/mnt/user/downloads/seepd` → `/watch` | drop-in folder for other apps |
| GPU (optional) | `/dev/dri` or NVIDIA runtime | hardware transcode (below) |
| PUID / PGID | `99` / `100` | Unraid's `nobody:users` convention |

Other containers on the same server (download managers, subscription
archivers) just write into the shared watch folder. No extra networking.

#### Hardware transcoding

The hub is where all encoding happens, so it is worth using the GPU:

- **Intel Quick Sync** (`/dev/dri`): H.264/HEVC on most chips; AV1 encode on
  Arc and newer iGPUs.
- **NVIDIA NVENC**: H.264/HEVC; AV1 on RTX 40 series and newer.
- **AMD AMF/VAAPI**: H.264/HEVC; AV1 on RX 7000 series and newer.
- **CPU fallback**: SVT-AV1. Slower, but the hub only has to beat a
  ~500 kbps link, which is easy even on modest CPUs.

The setup wizard detects available encoders and picks the best profile
automatically; the user can override per profile.

After install, the browser opens `http://localhost:8790` to the setup wizard.
The tray/menu bar icon shows seep status (idle, transcoding, N items queued)
and links back to the dashboard.

### 8.2 Hub setup wizard

1. **Welcome**: name this hub, create admin password.
2. **Tools**: seepd checks for `ffmpeg`. If missing, one click downloads a
   static build from a pinned source with a pinned checksum into seepd's own
   tools directory. Tools are updated by seepd, never system-wide.
3. **Connect your edge** (section 8.4).
4. **Add sources**: a grid of cards, each with a Connect button:
   - *Jellyfin*: server URL + sign in, seepd stores a token, not the password.
   - *Plex*: the server's own PIN sign-in flow.
   - *Podcasts*: paste a feed URL or import an OPML file.
   - *Folder*: pick a folder; anything new in it gets seeped.
   - *Integrations*: cards from enabled catalogs (section 8.3).
5. **Pick a quality**: one slider from "Most content" to "Best picture",
   with a live estimate: "about 26 hours of video per day at your link speed."
6. **Done**: dashboard with queue, transcode progress, and link health.

Everything the wizard does is written to `seepd.toml`, so power users can
version it or edit it by hand.

### 8.3 Integrations catalog

Third-party tools (download managers, archivers, other self-hosted apps)
plug in as **integrations**: small manifests that tell seepd how to install,
update, run, and talk to an external tool. Example shape:

```toml
id = "example-tool"
name = "Example Tool"
kind = "exec"                 # exec | folder | api
install = { source = "github-release", repo = "owner/tool", verify = "sha256" }
update = "weekly"
run = ["{tool}", "--output", "{workdir}", "{args}"]
discover = { type = "rss", template = "{feed_url}" }
```

- The core repo ships **no** catalog entries that conflict with
  [legal-posture.md](legal-posture.md).
- Users add catalogs by URL in Settings, like adding a package repository.
  Catalogs are separate repositories maintained by whoever publishes them.
- Installing an integration is one click; seepd downloads the tool from its
  official release, verifies it, keeps it updated, and runs it sandboxed in
  its own directory with a timeout.
- Integrations that wrap a full app (e.g. a subscription manager with its own
  UI) can be run as a managed Docker container instead, and seepd watches its
  output folder.

### 8.4 Connecting hub and edge

Pairing must not require port forwarding, WireGuard configs, or knowing an
IP address.

- **Built in, no account needed**: iroh handles NAT traversal and relaying
  (section 3.3). No port forwarding, no VPN, no third-party sign-in. Works
  through CGNAT on both ends.
- **Relay choice**: use the public iroh relays (default, encrypted
  pass-through only) or run your own relay, e.g. as a second container on
  Unraid or on a small VPS.
- **Existing VPN**: if hub and edge already share Tailscale/WireGuard, iroh
  finds the direct path over it automatically.

**Pairing**: the hub shows a QR code and a short code (e.g.
`river-copper-seven`). The edge wizard asks for it. The code resolves to the
hub's node ID and a one-time secret; the hub then adds the edge's node ID to
its allow-list and the code expires.

### 8.5 Setting up the edge

- Download a ready **Raspberry Pi OS image** with seepd preinstalled, flash
  it with Raspberry Pi Imager (Wi-Fi set there), boot.
- Or install the `.deb` / Docker image on any existing Linux box.
- Browse to `http://seepd.local`, enter the pairing code, pick a storage
  drive and a disk quota. Seeping starts.

### 8.6 Running in the background

- Services restart on crash and start on boot.
- **Auto-update** (opt-in, on by default for tools, off by default for seepd
  itself): signed releases, staged rollout, automatic rollback if the new
  version fails its health check.
- **Health page** on both sides: link quality, last contact, disk space,
  failed tasks, with plain-language fixes ("ffmpeg failed: profile needs AV1,
  try the H.264 profile").
- **Notifications** (optional): desktop notification on the hub, and a
  "new stuff arrived" badge on the edge UI.
- **Backups**: one-click export/import of config + database.

## 9. Security

- Hub accepts link connections only from paired node IDs; the local web UI
  requires a login and the edge UI binds to LAN by default.
- All link traffic is QUIC/TLS 1.3, end-to-end encrypted between node keys,
  including when it passes through a relay.
- External modules run as subprocesses with a restricted working dir and a
  timeout; they never see edge credentials.
- No telemetry. Ever.

## 10. Open questions

1. Single-hub/single-edge only for v1, or multiple edges from day one?
2. Should the hub be able to run on a cheap VPS (no local media), with Jellyfin
   reachable over the tunnel?
3. Pairing code transport: how does a short code resolve to a node ID
   without a central server? (Options: hub-generated ticket shown as QR,
   short code via iroh's DNS/pkarr discovery, or the user's own relay.)
4. Watch-state sync back to Jellyfin/Plex (mark as watched upstream)?
5. The edge currently keeps finished items twice: in the blob store and as a
   plain file in the library. Drop the blob after export (loses dedupe and
   re-serving), or serve the library straight from the store?
