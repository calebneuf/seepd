# Modules

A module finds things on the hub side and fetches their originals. The hub
then shrinks them with a **profile** (ffmpeg) and seeps them to the edge.

Every module reaches its content one of three ways:

| Transport | What it means | Modules |
|-----------|---------------|---------|
| **service** | seepd calls another app's HTTP API on its port, with your key | `plex`, `jellyfin`, `tubearchivist`, `podcast` |
| **exec** | seepd runs a program you installed on the hub | `exec` (your adapter), and ffmpeg for profiles |
| **local** | seepd reads files the hub can already see | `folder` |

Use **service** when an app on your server already has the content and an
API (Plex, Jellyfin, an archiver). Use **folder** when an app just writes
files to a share. Use **exec** for anything else: a script, a CLI tool, or a
bridge to some other API. Adapters live outside this repository (see
[legal-posture.md](legal-posture.md)).

## Configure

Add `[[hub.module]]` tables to `seepd.toml`, then restart the hub. Secrets
can be inline or `"env:NAME"` to read an environment variable (handy in a
Docker/Unraid template).

```toml
[[hub.module]]
name = "plex"                       # what you type on the command line
kind = "plex"
url = "http://192.168.1.10:32400"   # the server's LAN address
token = "env:PLEX_TOKEN"            # your X-Plex-Token
profile = "video-480p"              # default; override per add with --profile
sync_watched = true                 # optional: see "Watched status" below

[[hub.module]]
name = "jf"
kind = "jellyfin"
url = "http://192.168.1.10:8096"
api_key = "env:JELLYFIN_KEY"        # Dashboard → API Keys
profile = "video-480p"
sync_watched = true                 # optional
user = "me"                         # whose watched status; default: first admin

[[hub.module]]
name = "tubes"
kind = "tubearchivist"
url = "http://192.168.1.10:8000"
token = "env:TA_TOKEN"              # Settings → Application → API token
profile = "video-480p"
sync_watched = true                 # optional

[[hub.module]]
name = "pods"
kind = "podcast"
feeds = ["https://example.org/feed.xml"]
profile = "audio-speech"

[[hub.module]]
name = "downloads"
kind = "folder"
path = "/watch"                     # as the hub sees it (inside the container)
profile = "video-480p"

[[hub.module]]
name = "books"
kind = "audiobookshelf"
url = "http://192.168.1.10:13378"
token = "env:ABS_TOKEN"             # Settings → Users → you → API token
profile = "audio-speech"            # ~13 MB per hour
sync_watched = true                 # optional: finished on the edge = finished there

[[hub.module]]
name = "weather"
kind = "forecast"                   # Open-Meteo, open data, no key
units = "imperial"                  # or "metric" (default)
refresh = "6h"                      # fresh forecasts on their own; "0s" = only on request
aurora = true                       # optional: NOAA aurora chance and 3-day Kp on each page
places = [
  { name = "Moab", lat = 38.573, lon = -109.549 },
  { name = "Home", lat = 40.76, lon = -111.89 },
]

[[hub.module]]
name = "maps"
kind = "maps"                       # needs go-pmtiles; the Docker image has it
regions = [
  { name = "Utah", bbox = [-114.05, 37.0, -109.04, 42.0], maxzoom = 12 },
  { name = "Moab", bbox = [-109.7, 38.45, -109.4, 38.7], maxzoom = 15 },
]

[[hub.module]]
name = "cams"
kind = "frigate"
url = "http://192.168.1.10:5000"    # Frigate's internal API port
days = 2                            # digest covers this many days
cameras = ["front_door"]            # optional; default all
labels = ["person", "car"]          # optional; default all
refresh = "6h"

[[hub.module]]
name = "mytool"
kind = "exec"
command = ["/config/tools/my-adapter", "--some-flag"]
timeout = "2h"                      # fetch time limit; list gets 1/10, min 30 s
```

`seepd hub` checks every module at start and refuses to run on a mistake
(unknown field, missing secret, duplicate name).

## Use

```sh
seepd hub modules                      # what is configured, and how it connects
seepd hub browse plex                  # libraries (folders), then recently added
seepd hub browse plex section:1        # everything in library 1, A to Z
seepd hub browse plex "some show"      # search; shows come back as folders (+)
seepd hub browse plex show:12345       # every episode in that show
seepd hub add plex 12346 12347         # queue episodes; one task each
seepd hub add plex 12348 --profile none   # send the original, no transcode
seepd hub tasks                        # queued → fetching → transforming → ready
```

Folder IDs per module:

| Module | Browse queries |
|--------|----------------|
| `plex` | text search; `sections`, `section:<key>`, `show:<key>`, `season:<key>` |
| `jellyfin` | text search; `series:<id>` |
| `tubearchivist` | text filter on title/channel; `channels`; `channel:<id>` |
| `podcast` | text filter; `feeds`; `feed:<n>`; any feed URL |
| `folder` | text filter on the path |
| `audiobookshelf` | book libraries; `library:<id>`; text search |
| `forecast` | the configured places; fetch a name or `lat,lon` |
| `maps` | the configured regions; fetch a name or `bbox:w,s,e,n[,maxzoom]` |
| `frigate` | `digest` (a page of the last `days`), then events with clips; text filter |
| `exec` | whatever the adapter supports |

A task that was running when the hub stopped is marked failed on the next
start; add it again.

The same browsing and queueing works from the edge page: **Get more** in
the sidebar lists the hub's modules, browses them through the link, and
queues picks with a quality choice and a size and time estimate. Picks made
while the link is down wait on the edge and are sent when it comes back.

Each item carries a little metadata (movie, episode, channel, season and
episode numbers, running time, summary) and, where the source has one, a
small cover image (at most 400 kB). The edge page uses it to shelve things:
Movies, TV shows, Socials, Podcasts, Music. Files with no metadata are
guessed from their name: `Show.Name.S01E02.Title.mkv` is an episode,
`Film Name (1999).mkv` is a movie.

## Books, forecasts, maps, cameras

- **Audiobookshelf**: a book made of several files is joined into one by
  the hub (with ffmpeg), so it plays as one item with one resume point. It
  shelves under Audiobooks, by series or author.
- **Forecasts**: one small page per place (a few kB, no scripts): now, 48
  hours, and 7 days. The hub makes fresh ones every `refresh`; the edge
  keeps only the newest per place, under Weather. Data © Open-Meteo.com
  (CC BY 4.0). With `aurora = true` each page also shows NOAA's chance of
  aurora overhead now (OVATION, refreshed by NOAA every few minutes, so a
  shorter `refresh` like `"1h"` helps on active nights) and the 3-day Kp
  forecast, against roughly what Kp it takes to see it from that place.
- **Maps**: the hub cuts the region out of the newest daily Protomaps
  build of OpenStreetMap, fetching only the tiles inside it. The edge page
  shows it as a zoomable map that needs no internet. Size grows about 4x
  per zoom level: a state at zoom 12 is a few hundred MB, a town at 15 a
  few tens. Map data © OpenStreetMap contributors (ODbL).
- **Frigate**: the digest is one page with every event of the last `days`
  (snapshot, camera, label, zones, time), grouped by day. A fresh one comes
  every `refresh` and replaces the last. Clips can be queued one by one
  under Get more. Use Frigate's internal port (5000); add `token` if it sits
  behind an authenticating proxy.

## Watched status

With `sync_watched = true` on a `plex`, `jellyfin`, or `tubearchivist`
module, finishing something on the edge (playing to the end, or "Mark
watched") marks it watched on that server too, and "Mark not watched"
undoes it. The edge keeps these notes until the hub has them, so watching
offline is fine; they go out when the link is back. It's off by default:
it's the only thing seepd ever changes on those servers.

- Plex: played/unplayed for the account the token belongs to.
- Jellyfin: played/unplayed for `user` (or the first administrator).
- TubeArchivist: watched/unwatched, which also lets its "delete watched
  videos after N days" setting clean up videos watched in the van.
- Audiobookshelf: finished/not finished for the token's user.

## Profiles

A profile is a list of ffmpeg output options. Built in:

| Profile | Output | Rough size/hour |
|---------|--------|----------------:|
| `video-480p` | AV1 220k + Opus 48k, WebM | ~120 MB |
| `video-720p` | AV1 450k + Opus 64k, WebM | ~230 MB |
| `video-480p-h264` | H.264 + AAC, MP4 (older players) | ~230 MB |
| `video-talk` | AV1 100k at 15 fps + mono Opus 32k | ~60 MB |
| `audio-speech` | mono Opus 28k | ~13 MB |
| `audio-music` | Opus 96k | ~43 MB |

`none` (or `original`) skips transcoding. Add or override profiles
(`kbps` is optional; it lets the edge estimate sizes before picking):

```toml
[hub]
ffmpeg = "/usr/bin/ffmpeg"   # default: "ffmpeg" on PATH
max_jobs = 2                 # fetch + transcode tasks at once

[hub.profile.audio-tiny]
ext = "opus"
kind = "audio"
ffmpeg = ["-vn", "-c:a", "libopus", "-b:a", "16k", "-ac", "1"]
kbps = 16
```

The AV1 profiles need an ffmpeg built with `libsvtav1` (most "full"
builds). Hardware encoders come in M3.5.

## Unraid: plugging in other containers

seepd talks to other containers over the LAN like any client. Give it the
server's IP and the app's port (not `localhost`, which inside a container
means seepd itself), or put them on one custom Docker network and use
container names.

- **Plex / Jellyfin**: `plex` / `jellyfin` module. Browse and pick; seepd
  downloads the original over the LAN and transcodes it.
- **TubeArchivist**: `tubearchivist` module. Read-only on purpose: seepd
  moves videos that app has *already* archived for you. Subscriptions and
  the download queue stay in its own UI.
- **Apps that just write files** (subscription downloaders, ytdl-sub,
  Pinchflat, MeTube, and the like): mount their output share into seepd and
  use a `folder` module. Or point Plex/Jellyfin at that share and browse it
  there, which gives you nicer titles.
- **Anything else** (an app with an API seepd doesn't know, a custom
  pipeline): write a small `exec` adapter.

seepd moves and compresses what *you* already have access to. It does not
ship code that downloads from commercial platforms; that is a deliberate
line, explained in [legal-posture.md](legal-posture.md).

## Exec protocol (v1)

seepd runs the configured `command` with a verb appended. Environment:
`SEEPD_EXEC_PROTOCOL=1`, and for `list`, `SEEPD_LIMIT=<n>`. Stdin is empty.
Exit 0 on success; on failure, the last lines of stderr are shown to the
user. Stderr is otherwise logged at debug level.

**`list [query]`** prints JSON on stdout:

```json
{"items": [
  {"id": "abc", "title": "Episode 1", "kind": "video",
   "group": "Some Show", "size": 123456789, "date": "2026-11-01",
   "duration_secs": 1500},
  {"id": "show-7", "title": "Some Show", "kind": "folder"}
]}
```

Only `id` and `title` are required. `kind` defaults to `file`; use `folder`
for entries the user can browse into (seepd passes the ID back as `query`).
`duration_secs` lets the edge estimate the size after a profile shrinks it.
A bare array also works.

**`fetch <id> <dir>`** writes one file into `<dir>` (an empty folder seepd
creates and deletes afterwards). Optionally print:

```json
{"file": "name-in-dir.mkv", "title": "Episode 1", "kind": "video",
 "cover": "poster.jpg",
 "meta": {"collection": "tv", "series": "Some Show", "season": 1,
          "episode": 1, "name": "Pilot", "duration_secs": 1500}}
```

`cover` names a small image the program also wrote into `<dir>` (ignored
above 400 kB). `meta` fields are all optional: `collection` (`movies`, `tv`,
`socials`, `podcasts`, `music`, `videos`), `series`, `season`, `episode`,
`name`, `year`, `date`, `duration_secs`, `summary`. Without `meta`, seepd
guesses from the title.

With no output, seepd takes the largest file in `<dir>` and titles it after
the file name.

Minimal adapter (lists and copies files from a directory):

```sh
#!/bin/sh
SRC=/mnt/media
case "$1" in
  list)
    printf '{"items":['
    sep=''
    for f in "$SRC"/*; do
      n=$(basename "$f")
      printf '%s{"id":"%s","title":"%s"}' "$sep" "$n" "${n%.*}"
      sep=','
    done
    printf ']}\n' ;;
  fetch) cp "$SRC/$2" "$3/" ;;
  *) echo "unknown verb $1" >&2; exit 1 ;;
esac
```

(Real adapters should JSON-escape names; any language works.)
