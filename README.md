# seepd

**A trickle-sync media and data daemon for slow, metered, or intermittent links.**

seepd lets a well-connected machine (the **hub**) do the heavy lifting, fetching,
transcoding, and compressing content, while a small machine on a slow link
(the **edge**, e.g. a Raspberry Pi in a van on a 512 kbps satellite plan) slowly
*seeps* the results down in the background, using only bandwidth you are not
using for real work.

You give seepd a task. It seeps on it. Later, it is just there.

> Status: **early (M3 done).** A hub can publish files and a paired edge
> seeps them down: rate-capped, scheduled, yielding to your other traffic,
> verified, and resumable after crashes, with a web page to watch it from.
> Modules pull from Plex, Jellyfin, TubeArchivist, podcasts, folders, or your
> own program, and ffmpeg profiles shrink them first. Built on young
> networking libraries; not for
> important data. See [docs/design.md](docs/design.md) and [ROADMAP.md](ROADMAP.md).

## Try it

Requires Rust 1.91 or newer.

```sh
cargo build --release
```

On the **hub** (home server):

```sh
seepd hub                     # keep running
seepd hub pair                # prints: seepd edge pair seepd1...
seepd hub add file ./talk.webm

# with modules in seepd.toml (see docs/modules.md):
seepd hub browse plex "some show"
seepd hub add plex 12346 --profile video-480p
seepd hub tasks
```

On the **edge** (the Pi):

```sh
seepd edge pair seepd1...     # once
seepd edge                    # keep running; seeps in the background
seepd edge status             # rate, RTT, ETA, progress; files land in data/edge/library/
seepd edge pause 2h           # or no duration; `seepd edge resume` to continue
```

While `seepd edge` runs, open **http://<the Pi>:8791** on any phone, laptop, or TV
browser in the van: your library on shelves (movies, TV shows by season,
social video channels, podcasts), a player that resumes where you left off and
rolls on to the next episode, what is still seeping, the rate and ETA, and
pause buttons. **Get more** browses the hub's sources and queues things to
fetch, with a size and time estimate first. It needs no internet. Set a
password from the page (or `seepd edge password`) and every device must log
in; logins last 30 days and survive reboots.

To start the edge at boot and survive power cuts (a van's normal state), use
the systemd unit in [packaging/systemd](packaging/systemd/README.md). It
covers a USB SSD for the data and a read-only SD card for the OS.

seepd backs off on its own when your other traffic makes the link's latency
climb (`[edge.adaptive]`), and `[[edge.schedule]]` windows can open it up
overnight or shut it during work hours. See the design doc, section 4.

By default hub and edge find each other through iroh's public relays and
DNS lookup, so no port forwarding is needed. Set `[link] mode = "direct"` to
use only direct connections (LAN or your own VPN). `seepd config init` writes
a config with every option.

## Why

Low-tier satellite and cellular plans (for example ~500 kbps "standby" tiers)
are plenty for SSH, git, chat, email, and docs, but useless for streaming.
Over a day, though, 500 kbps is roughly **5 GB**. If something fetches,
compresses, and queues content ahead of time, that is hours of watchable
video, plus podcasts, articles, package caches, and offline reference material.

## How it works

```
   ┌──────────── HUB (home server / VPS, fast link) ────────────┐
   │  sources ──► fetch ──► transcode/compress ──► blob store    │
   │  (your Jellyfin, your Plex, RSS, podcasts, URLs, ...)       │
   └────────────────────────────┬────────────────────────────────┘
                                │  encrypted P2P QUIC (iroh), NAT-traversing
                                │  resumable, rate-limited, pull-only
   ┌────────────────────────────▼────────────────────────────────┐
   │  EDGE (Raspberry Pi, slow link)                              │
   │  seeper (pulls blobs when link is idle)  ──► local library   │
   │  web UI on LAN: watch, read, listen, queue new tasks         │
   └──────────────────────────────────────────────────────────────┘
```

- **Hub** runs source modules, transcodes to small, efficient formats
  (e.g. AV1/HEVC video + Opus audio at a per-task bitrate budget), and stores
  results as content-addressed (BLAKE3) blobs.
- **Edge** pulls blobs in priority order, yields bandwidth the moment you
  start using the link, survives dropouts, and serves everything locally on
  your LAN.
- **Tasks** are tiny requests ("grab this playlist at 360p", "mirror these
  podcasts", "fetch this article") sent from edge to hub. The hub does the
  work; the edge seeps the result.

## What seepd is not

- Not a piracy tool. seepd ships **no** module that circumvents DRM or access
  controls, and it is designed for content **you already have the right to
  access**: your own media server, public feeds, public domain archives.
- Not a hosted service. You run both ends. Nothing is shared between users.

See [docs/legal-posture.md](docs/legal-posture.md) for the full policy.

## Docs

- [Design](docs/design.md): architecture, transport, bandwidth math, modules
- [Modules](docs/modules.md): Plex, Jellyfin, TubeArchivist, podcasts, folders, exec protocol, profiles
- [Legal posture](docs/legal-posture.md): what the project will and will not ship
- [Roadmap](ROADMAP.md)
- [Contributing](CONTRIBUTING.md)

## License

[Apache License 2.0](LICENSE). The name "seepd" is not licensed for use by
forks or derived products to imply endorsement (see section 6 of the license).
