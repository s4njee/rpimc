# rpimc — Plan v1: Movies, TV Shows and Anime

**Target.** Raspberry Pi 5 (`neo.local`, 4 GB, Samsung 4K TV), which the
decisions and budgets below were measured on. A Pi 4 was tried as the target
on 2026-12-30 and dropped the same day; rpimc never ran on it.

**Goal of v1.** A 10-foot media center that boots on a Raspberry Pi straight
into a web interface. It scans movies, TV shows and anime from local folders
and network shares, identifies them with content scrapers, and plays them
with hardware HEVC decode: SDR without leaving the interface, HDR10 at 12-bit
with the TV switched to the film's own frame rate. The interface is HTML and
CSS, so its look can be changed freely.

**Not in v1.** Music, photos, games and emulators, live TV/PVR, Plex/Jellyfin/
Trakt sync, multiple profiles, downloads, add-ons, Dolby Vision, and HDR
inside the compositor. The architecture leaves room for all of them; the
stories do not build them.

**Where this comes from.** The 2026-11-03 spike (`spike/README.md`) measured
every display decision below on `neo.local` (Pi 5, 4 GB, Samsung 4K TV). The
predecessor, Atrium (`~/Projects/xbmc/atrium`), is the reference for file-name
parsing, scraper behaviour and Pi playback (`packaging/pi/VERIFIED.md`). Port
its rules and test cases; do not port its C++.

Design source of truth: `~/Projects/xbmc/design_handoff_atrium_tv/README.md`
(tokens, screens, focus model), copied into `design/` in story F0.1.

---

## 1. Fixed decisions

These were measured in the spike and are not reopened in v1.

| Area | Decision | Evidence |
|---|---|---|
| Target OS | Raspberry Pi OS Trixie Lite 64-bit, distro `ffmpeg`/`mpv` (`+rpt` builds), boots to console | Only Raspberry Pi's FFmpeg drives the HEVC decoder |
| Display memory | `dtoverlay=vc4-kms-v3d,cma-512` in `config.txt` | 64 MB CMA ran out and cage failed to start at 4K |
| Compositor | **cage** (wlroots 0.20) as a kiosk, started and stopped by the backend | Chromium + cage: 55–60 fps navigating 300 posters |
| Webview | **Chromium** kiosk, `--ozone-platform=wayland --force-device-scale-factor=1` | WPE/Cog: 4–17 fps on the same page |
| UI resolution | Output 3840×2160@60 at Wayland scale 2; the UI renders at 1920×1080 and cage upscales | Native 4K Chromium: 43 fps; 1080p upscaled: 56.5 fps |
| SDR playback | mpv `--vo=dmabuf-wayland --hwdec=drm`, a Wayland window above Chromium inside cage | 4K60 HEVC: 0 / 1441 dropped, speed 1.000, 0.6–0.8 s to first frame |
| HDR playback | **Handoff**: stop cage, raise `max bpc`, run Atrium's patched mpv on KMS (`drmprime-overlay`, video on the primary plane) with `--drm-mode=WxH@R`, restart cage | BT2020_RGB at 12-bit, 4K@23.976 and @25, 0 drops; HDR seen on the TV |
| HDR inside cage | Not in v1 | cage 0.3.1 has no `wp_color_manager_v1` |
| Backend | **Rust** service outside cage: tokio, axum (HTTP + WebSocket), rusqlite | Must outlive cage to supervise the handoff; one small binary next to Chromium in 4 GB |
| Frontend | **TypeScript + Vite + SolidJS**; types generated from Rust with `ts-rs` | Fine-grained updates: a focus move touches two cards, not the grid |
| Navigation | Port the spike's `nav.js`: layout-rect spatial nav, per-region memory, region exit rules | Measured on the Pi; 80 lines we control |
| Grid scrolling | Compositor-only `transform` scrolling plus **row virtualization** | The spike tested 300 cards; real libraries have 1,000+ |
| Storage | SQLite (rusqlite, bundled), versioned migrations | Proven in Atrium |
| Theming | CSS custom properties; a theme is a CSS file of tokens; screens never hardcode a value | The reason for the webview |

**Codec expectations** (Pi 5 silicon, from Atrium): HEVC Main/Main10 up to
4Kp60 in hardware. H.264 in software, fine to 1080p60. VP9 and AV1 in
software, up to 4K30 at best. The player shows these limits rather than
silently stuttering.

---

## 2. Architecture

```
systemd (rpimc.service, after seatd and the user manager, works offline)
 └─ rpimc (Rust)                         HTTP/WS :8787, SQLite, scrapers, scanner
     ├─ cage -d -s                       UI owner; restarted around HDR playback
     │   ├─ chromium --kiosk http://127.0.0.1:8787/
     │   └─ mpv --vo=dmabuf-wayland      SDR playback, a window above Chromium
     └─ /opt/rpimc-mpv/bin/mpv           HDR playback on KMS while cage is down
```

- **The backend owns policy; the browser is a view.** Library, playback
  state, resume points and scraping live in Rust. The UI reconnects after a
  restart and asks for its state, so a Chromium restart around HDR loses
  nothing: the backend already restores focus (spike: `/api/ui-state`).
- **One API, two clients.** The TV UI and a phone remote (later) use the same
  HTTP/WS API. Development runs the whole stack on a desktop, with the UI in a
  normal browser and mpv in a window.
- **Players are child processes** controlled over mpv's JSON IPC, as in the
  spike and in Atrium's external player.

### Repository layout

```
rpimc/
  Cargo.toml                 workspace
  crates/
    library/                 schema + migrations, scanner, name parsing, media probing
    scrape/                  provider trait, TMDB, AniList, OMDb, NFO/local, anime mapping, artwork
    player/                  routing, mpv IPC, SDR and HDR engines, resume/watched
    display/                 cage supervisor, output modes, handoff
    server/                  axum routes, WebSocket events, static files, ts-rs exports
    rpimc/                   main binary: config, wiring, systemd notify
  web/                       Vite + Solid + TS; src/nav, src/screens, src/theme
  design/                    Atrium handoff copy (tokens, screen specs)
  packaging/pi/              install.sh, systemd unit, config template, mpv-build.sh + overlay-hdr.patch
  tools/                     deploy.sh, make-fixtures.sh, bench.sh, record-fixtures (scraper HTTP)
  spike/                     kept as the measured reference
  plan.md
```

Interfaces later epics plug into without refactoring:

- `library::Item` has a `kind` (movie, episode; song or game later) and an
  `artwork` map keyed by role.
- `scrape::Provider` (search, details, images) with a per-provider rate
  limiter. TVDB, AniDB or MusicBrainz later implement the same trait.
- `player::Route` (InCompositor, Handoff). A future RetroArch or Moonlight
  session is another `Handoff` child, as in Atrium.
- `web/src/screens` is a route registry; Music or Games are new routes.

---

## 3. Library model

| Table | Holds |
|---|---|
| `source` | root path, kind (`movies`, `shows`, `anime`), mount spec, health |
| `file` | path, size, mtime, missing flag, probe result (codec, resolution, fps, transfer, bit depth, DV profile, audio/subtitle tracks, chapters, runtime) |
| `movie` | title, original title, year, plot, tagline, runtime, certification, genres, collection, provider ids, match state, field locks |
| `series` | title + romaji/english/native for anime, year, plot, status, genres, numbering (`seasonal` or `absolute`), provider ids, match state, field locks |
| `season`, `episode` | numbers (season, episode, episode end, absolute), titles, air dates, plots, stills |
| `item_file` | links movies/episodes to files: versions, multi-part, multi-episode files |
| `artwork` | owner, role (poster, backdrop, logo, still, banner), source (local/provider), cached paths per size |
| `rating` | owner, source (tmdb, imdb, rotten_tomatoes, metacritic, anilist), value, votes, fetched_at |
| `credit` | owner, person, role/character, order |
| `playstate` | owner, position, duration, watched, play count, last played |
| `scrape_job` | owner, provider, state, attempts, next attempt, last error |

Rules carried over from Atrium:

- **Local data wins.** NFO files, `series.json`, and artwork next to the
  files are authoritative over provider data and are never overwritten.
- **Manual edits lock fields.** A refresh never changes a locked field.
- **Missing is not deleted.** Files absent from a successful walk are marked
  missing; their rows, play state and matches are kept.

---

## 4. Content scrapers

### 4.1 Framework

- **Match states:** `pending → matched | unmatched | failed`. A transport error
  leaves the item pending with exponential backoff. HTTP 401 stops that
  provider for the run and surfaces a settings error. HTTP 429 honours
  `Retry-After` and pauses only that provider.
- **Rate limits per provider** (token bucket): TMDB ≤ 20 req/s; AniList one
  request per 2.5 s (Atrium's tested value, under AniList's per-minute
  limit); OMDb by daily quota. Limits are config values.
- **Jobs are persisted** in `scrape_job`, so a reboot mid-scrape resumes.
  Scraping never blocks scanning: new files appear at once with local
  artwork or a placeholder, then fill in.
- **Credentials** (TMDB v3 key or v4 read token, OMDb key) live in
  `~/.config/rpimc/secrets.toml` (0600). They are sent in headers where the
  API allows, and URLs pass through a redactor before any log line.
- **Tests never touch the network.** Providers take an `HttpClient` trait;
  tests replay recorded JSON fixtures captured by `tools/record-fixtures`.
- **Attribution:** Settings → About shows the TMDB notice and logo TMDB's
  terms require, and credits AniList and OMDb.

### 4.2 Identification (shared)

1. **Overrides first:** `series.json` (`tmdb_id`, `anilist_id`, `numbering`,
   stable `id`), Kodi `movie.nfo` / `tvshow.nfo` `<uniqueid>`, and
   `{tmdb-123}` or `[tmdbid-123]` tags in folder names.
2. **Parse names** with Atrium's rules as the spec:
   - **Movies:** `Title (Year)` and scene `Title.Year.2160p…`. The last
     separator-bounded year wins (`Blade.Runner.2049.2017` → 2017). Samples,
     trailers and extras are ignored.
   - **Episodes:** `S01E02`, `1x02`, `S01E01E02` ranges, date-based names, and
     fansub `[Group] Title - 01 (1080p) [CRC]` absolute numbering.
   - **Folders:** `Title (2019) [BD 1080p]`, and `Season 2` / `S02`.
3. **Search and score** title similarity (normalised, plus alternative
   titles), year (±1 tolerated), and kind. Auto-accept only above a
   threshold with a clear lead over the runner-up; otherwise `unmatched`,
   waiting for the user.
4. **Manual fix:** search, show all candidates with poster and year, the user
   picks one, and the match is locked.

### 4.3 Movies: TMDB, then OMDb

- `search/movie` (`query`, `year`, then without the year), then `movie/{id}`
  with `append_to_response=credits,images,release_dates,external_ids,videos`.
- **Stores:** titles, plot, tagline, runtime, genres, collection, regional
  certification, cast and crew (top 15 cast), IMDb id, TMDB vote.
- **Images:** poster, backdrop and clear **logo** (for hero titles),
  preferring the UI language, then no-language images, then English.
- **Versions:** several files with one TMDB id form one card with a version
  picker (4K HDR vs 1080p, Director's Cut). Atrium K2.10 is the reference.
- **OMDb** (optional key): IMDb, Rotten Tomatoes and Metacritic scores by
  IMDb id, refreshed every 30 days.

### 4.4 TV shows: TMDB

- `search/tv` (`first_air_date_year`), then `tv/{id}` with
  `external_ids,images,content_ratings,credits`, then
  `tv/{id}/season/{n}` for every season present on disk (plus season 0 for
  specials) for episode titles, plots, air dates and stills.
- **Episode mapping:** S/E numbers by default. Absolute numbering (set by
  `series.json` or detected from file names) maps through cumulative season
  counts. Alternative orders (DVD, story arcs) use a TMDB episode group id
  in `series.json`.
- **Multi-episode files** link one file to several episodes. Date-based
  shows match on air date.
- Refresh continuing series weekly; ended series only on request.

### 4.5 Anime: AniList for identity, TMDB for episodes

Anime is decided by the **source kind** (an `anime` share), as in Atrium,
not guessed from content. A single source of truth avoids misfiled
documentaries.

- **AniList (GraphQL, no key):** search by the cleaned title, scoring
  romaji, English, native and synonyms, plus year and format (`TV`, `MOVIE`,
  `OVA`, `ONA`). It stores the three titles, description, genres, tags,
  average score, status, next airing episode, cover (extra large) and banner.
- **Seasons.** AniList makes each season its own entry, linked by `SEQUEL`
  relations; TMDB usually puts all seasons under one show. The mapping:
  - **A folder with season subfolders:** match the folder to the *first*
    entry, then walk `SEQUEL` relations (TV formats only) to map `Season N`
    to the Nth entry.
  - **A folder per season** (`Frieren S2`): match that entry directly.
  - **Overrides:** `series.json` pins `anilist_id` per series or season.
- **Episode titles and stills from TMDB** through an id mapping:
  - AniList → TMDB/TVDB ids come from the community *Fribb/anime-lists* JSON,
    downloaded weekly and cached; treat the format and location as
    "verify at implementation".
  - An AniList entry maps to a TMDB season by matching its start date to the
    TMDB season's air date. If that fails, cumulative episode counts give an
    absolute offset.
  - TMDB never changes the AniList match; it only fills episode details, as
    in Atrium.
- **Title preference** is a setting: English, romaji or native, falling
  back in that order.
- **Anime films** in an anime source (AniList format `MOVIE`) are movies
  flagged anime. They appear on the Anime screen under a Films filter, not
  in Movies, unless the user changes that.
- **Airing shows:** the next episode's number and date from AniList show on
  the series page; refresh airing series daily.

### 4.6 Artwork pipeline

- Download the provider original at a bounded size (posters 780w, backdrops
  1920w, stills 500w, logos original), then **resize to display sizes** and
  store content-addressed under `~/.local/share/rpimc/art/`. Card posters fit
  the 1080p layout (about 240×360). The spike showed WebKit repainting large
  images per frame; Chromium was fine, but small images keep decoding and
  memory cheap on 4 GB.
- Serve with `Cache-Control: immutable` and a content hash in the URL.
- Local `poster.jpg`, `folder.jpg`, `fanart.jpg`, `<file>-poster.jpg` and
  `logo.png` always win.

---

## 5. Playback

### 5.1 Routing (decided at Play from the stored probe)

| Content | Route | Notes |
|---|---|---|
| SDR, any codec | **In cage**: mpv `dmabuf-wayland` | The output switches to the content's rate if it isn't 60/30 (story P3.4) |
| HDR10 / HDR10+ (PQ) | **Handoff**: patched mpv on KMS | `--drm-mode=WxH@R` from the probe; `max bpc` 12 first |
| HLG | In cage, tone mapped to SDR | Includes the HLG base layer of Dolby Vision profile 8.4 |
| Dolby Vision profile 8.1 | Handoff on its HDR10 base layer | Profile 8.2 plays its SDR base layer in cage |
| Dolby Vision profile 5 | Refuse with an explanation | No HDR10 base layer; colours would be wrong |
| Software codecs (H.264 > 1080p60, VP9/AV1 4K) | In cage, with a warning on the detail page | `dmabuf-wayland` with software frames is unverified (P3.1) |

### 5.2 Controls

- **The OSD is mpv's**, drawn by an rpimc Lua script with colours exported
  from the active theme (as Atrium's `atrium-overlay.lua`). It is the same in
  both routes, because Chromium is not running during a handoff.
- **Input:** keyboards use Wayland in the library and SDR player. During a
  handoff, the backend reads the keyboard through evdev. The backend handles
  CEC remotes exposed as Linux CEC input devices and gamepads with a D-pad
  across both playback routes and the kiosk menu. During playback it sends
  keys to mpv over IPC. Both playback routes use the same mpv bindings.
- **Resume and watched:** the backend polls `time-pos` and saves on stop and
  every 10 s. An item counts as watched past 90% or when the credits
  chapter starts.
- **Up next:** at the end of an episode, a 10 s countdown on the OSD plays
  the next one. For a handoff, mpv is kept running for the next file when
  its route is also a handoff, to avoid two cage restarts.

---

## 6. Epics and stories

Format: **ID — title.** *As a … I want … so that …* Acceptance criteria are
checkboxes. Effort is S (≤ 1 day), M (≤ 3 days) or L (≤ 1 week).

### Epic F0 — Foundations

Goal: a workspace that builds on the desktop and the Pi, with the spike's
display behaviour reproduced in Rust.

**F0.1 — Workspace and dev loop (M).** ✅ Complete. *As the developer I want one command
to run everything on my desktop so that I iterate without the Pi.*
- [x] Cargo workspace with the crates above; `web/` Vite + Solid + TS; `design/` copied from the Atrium handoff.
- [x] `cargo run` serves the built UI; `npm run dev` serves it with hot reload and proxies `/api` to the backend. The UI opens in any browser.
- [x] mpv plays in a window on the desktop through the same player code.
- [x] CI on push: `cargo fmt/clippy -D warnings/test`, `tsc`, `vitest`, web build.

**F0.2 — Cross-build and deploy (S).** ✅ Complete. *… so that a change reaches neo in one step.*
- [x] `cargo zigbuild --target aarch64-unknown-linux-gnu --release` from the desktop.
- [x] `tools/deploy.sh` copies the binary and web build to neo and restarts `rpimc.service`.

**F0.3 — Pi install script (M).** ✅ Complete. *As an owner I want one script to prepare a fresh Pi so that a reimage is cheap.*
- [x] Installs cage, seatd, chromium, mpv, ffmpeg, wlr-randr, pipewire; enables seatd and lingering.
- [x] Sets `cma-512` (with a backup and a reboot prompt) and builds Atrium's patched mpv into `/opt/rpimc-mpv`.
- [x] ~~Installs `rpimc-display-helper` with a sudoers rule.~~ Not needed: with the display released, rpimc becomes DRM master on open and sets `max bpc` without root (found on neo, 2026-11-03).
- [x] Idempotent: a second run changes nothing.

**F0.4 — Display supervisor (M).** ✅ Complete. *As the backend I want to own cage's lifecycle so that HDR can take the display.*
- [x] Starts cage + Chromium with the measured flags and sets 4K@60 at scale 2.
- [x] Stops cage by stopping its child (SIGTERM to cage alone leaves it waiting); confirms DRM master is free via the debugfs client list or a failed `SET_MASTER`.
- [x] Restarts cage if it crashes, with backoff; logs the reason.
- [x] Never exports `WAYLAND_DISPLAY` to cage; passes it to in-cage players.

**F0.5 — UI shell and navigation (M).** ✅ Complete. *As a viewer I want D-pad navigation to feel instant so that the TV feels like an appliance.*
- [x] Spatial nav ported from `spike/web/nav.js` with region memory and exit rules, unit-tested with fixed layouts.
- [x] Theme tokens from the Atrium handoff as CSS custom properties; a second theme proves a swap.
- [x] The benchmark (`?bench`) ships in the UI; `tools/bench.sh` runs it on neo and fails below budget (section 7).

**F0.6 — Boot to UI (S).** *As a viewer I want the Pi to start into rpimc so that I never see a console.*
- [ ] `rpimc.service` starts at boot without a login; the menu appears within 20 s of power-on.
- [ ] `systemctl stop rpimc` leaves the console usable.

### Epic L1 — Sources and scanning

**L1.1 — Local sources (S).** ✅ Complete. *As an owner I want to add a folder as Movies, TV Shows or Anime so that the scanner knows what it holds.*
- [x] Sources are configured in Settings and in `config.toml`; kind is required.
- [x] Health is shown per source (ok, unreachable, empty).

**L1.2 — Network sources (M).** ✅ Complete. *… so that my NAS libraries appear.*
- [x] NFS and SMB through the kernel clients, mounted by a root helper with an allowlist (Atrium's mount-helper model); xsync via `xs mount`.
- [x] xsfs is found by zeroconf (`_xsfs._tcp`) and preferred; NFS takes over for a folder of the same name. xsfs.ko is x86-only, so `crates/xsfs` is a FUSE client. A session that ends is mounted again.
- [x] xsfs compared with NFS on neo, 2026-12-30, one 1080p film over freya's Wi-Fi with nothing else on the link, medians of three rounds. Streaming: xsfs 41.8 Mbit/s, NFS 40.6. Longest wait for a 1 MB read: 237 and 395 ms. A 1 MB seek: 571 and 621 ms (worst 821 and 680). CPU: 10% and 8% of one core. Wi-Fi was the limit for both, so this says nothing about a cable.
- [x] A stale or unreachable mount never hangs a scan or the UI (time-limited stat in a worker).

**L1.3 — Name parsing (M).** ✅ Complete. *… so that files map to the right titles before any scraper runs.*
- [x] Movie, episode and folder parsers port Atrium's rules (`scanner.h`, `anime_names.h`).
- [x] Atrium's test cases are ported as a table-driven test, including fansub names, ranges and date shows.

**L1.4 — Scanner (L).** ✅ Complete. *… so that a library of thousands of files appears quickly.*
- [x] Incremental: unchanged size and mtime are skipped; missing files are flagged, not deleted.
- [x] Movies: one item per film, with versions, multi-part stacks and extras recognised.
- [x] Shows and anime: series per top-level folder, seasons from subfolders, episodes from names; `series.json` and NFO sidecars read.
- [x] Probes each new video once with ffprobe (codec, resolution, fps, transfer, DV profile, tracks, chapters) in a bounded worker pool.
- [x] inotify for local sources; a schedule for network sources. Progress is pushed over WebSocket.
- [x] 1,000 movies over NFS scan in under 2 minutes, excluding scraping.

### Epic S2 — Scrapers

**S2.1 — Scraper framework (M).** ✅ Complete. *As the developer I want one job system for all providers so that rate limits, retries and resumes behave the same.*
- [x] Persisted `scrape_job` queue, per-provider token buckets, backoff, 401/429 handling as in 4.1.
- [x] Credential redaction, tested: no key appears in any log line or error string.
- [x] Recorded-fixture HTTP client for tests; `tools/record-fixtures` refreshes them.

**S2.2 — Local metadata (M).** ✅ Complete. *As an owner I want my NFO files and artwork respected so that curated libraries stay curated.*
- [x] Kodi `movie.nfo`, `tvshow.nfo`, `season.nfo` and episode NFOs import as locked fields; `series.json` as in Atrium.
- [x] Local artwork files win over provider artwork.

**S2.3 — TMDB movies (M).** *As a viewer I want posters, plots, cast and ratings for my films.*
- [x] Search, scoring and auto-accept per 4.2–4.3; versions collapse to one card.
- [x] Images in the preferred language with fallbacks; logo stored when present.
- [ ] A fixture library of 50 tricky names (sequels, remakes, same-title different-year, foreign titles) matches ≥ 95% correctly, and no wrong auto-accepts.
  `tools/record-fixtures` captures the 60-name corpus with a configured key.
  `tools/record-fixtures --check` requires the recordings and applies the
  match-rate and wrong-match checks offline.

**S2.4 — TMDB TV (L).** ✅ Complete. *As a viewer I want every episode titled with its plot and still.*
- [x] Series, seasons (including specials) and episodes per 4.4.
- [x] Absolute numbering and episode groups configured from `series.json`; multi-episode files and date shows.
- [x] Weekly refresh for continuing series.

**S2.5 — AniList (M).** ✅ Complete. *As an anime viewer I want shows identified with their proper titles and art.*
- [x] GraphQL search and details with romaji/English/native/synonym scoring and a 2.5 s throttle.
- [x] Season entries resolved through `SEQUEL` relations or per-season folders (4.5).
- [x] Title-language preference setting.

**S2.6 — Anime episode mapping (L).** ✅ Complete. *… so that anime episodes have titles and stills too.*
- [x] AniList → TMDB ids via the cached community mapping (refreshed weekly, with the last good copy kept).
- [x] Season alignment by start date, falling back to cumulative counts; absolute-numbered fansub files land on the right episodes.
- [x] A fixture set of 20 multi-season and long-running series (split cours, recap episodes, specials) maps correctly; mismatches show as "episode details unavailable", never as wrong titles.

**S2.7 — OMDb ratings (S).** ✅ Complete. *As a viewer I want IMDb, Rotten Tomatoes and Metacritic scores on movie pages.*
- [x] Optional key; lookups by IMDb id; 30-day refresh; daily quota respected.

**S2.8 — Fix match (M).** ✅ Complete. *As an owner I want to correct a wrong match from the couch.*
- [x] From any detail page: search a provider, see candidates with poster/year/format, pick one; the match locks.
- [x] Unmatched items are listed in Settings → Library with the same flow.

**S2.9 — Artwork cache (M).** ✅ Complete. *… so that grids stay fast and storage stays bounded.*
- [x] Display-size derivatives per role, content-addressed, `immutable` caching (4.6).
- [x] Orphaned files are swept weekly; the cache size shows in Settings.

### Epic P3 — Playback

**P3.1 — SDR in cage (M).** *As a viewer I want films to start fast and play smoothly without leaving the interface.*
- [x] mpv `dmabuf-wayland` as a child with IPC; position and state stream to the UI over WebSocket.
- [ ] Verified on neo: 4K60 HEVC, 1080p60 H.264 and a 1080p VP9 file. Records which software-decoded formats work with `dmabuf-wayland` and adds a `gpu-next` fallback where needed.

**P3.2 — Resume and watched (S).** ✅ Complete. *… so that I pick up where I left off.*
- [x] Per 5.2; a resume prompt on Play; marking watched/unwatched from the UI.

**P3.3 — Tracks, subtitles and OSD (M).** ✅ Complete. *… so that I can pick audio, subtitles and chapters with the remote.*
- [x] rpimc Lua OSD with theme colours; audio and subtitle selection with language defaults; subtitle delay; chapters.
- [x] Embedded ASS subtitles (common in anime) render correctly.

**P3.4 — Refresh-rate matching in cage (M).** *As a viewer I want 24p films without judder.*
- [x] Before SDR playback at 23.976, 24, 25 or 50 fps, switch cage's output with `wlr-output-management` to the matching 4K rate, and restore 60 Hz after.
- [ ] Verified by eye on neo with a 23.976 film; the UI is still correct after the switch back.

**P3.5 — HDR handoff (M).** *As a viewer I want HDR films shown in HDR.*
- [x] Routing per 5.1 from the stored probe.
- [x] Stop cage → set `max bpc` 12 (no root needed once cage is gone) → patched mpv with `--drm-mode` from the probe → restart cage → UI restores focus.
- [ ] Verified on neo: BT2020_RGB, 12-bit, matching rate in debugfs; 0 drops at 4K23.976 and 4K25; black gap ≤ 1.5 s each way.

**P3.6 — Input during handoff (M).** ✅ Complete. *… so that the remote still works while the HDR film plays.*
- [x] The backend reads evdev keyboards, CEC and gamepads and drives mpv over IPC with the shared key map.
- [x] Cage is never running at the same time, so there is no double input.

**P3.7 — HDR edge cases (M).** ✅ Complete.
- [x] HLG signalling checked on the TV, or HLG is routed to SDR tone mapping with a note.
- [x] Dolby Vision profile 5 is refused with an explanation; profile 8 plays its HDR10 layer.
- [x] Up next between two HDR episodes keeps mpv running, with no cage restart in between.

**P3.8 — Audio (M).** *As a viewer I want sound through my TV or receiver.*
- [ ] PCM stereo and 5.1 through PipeWire on HDMI in both routes.
- [ ] Bitstreaming (AC-3, E-AC-3, DTS, TrueHD) is tested per format and documented; failures fall back to PCM. Atrium left this unverified.
  The SDR Playback Audio and HDR Playback Audio fixtures from
  `tools/make-fixtures.sh` each have labelled PCM stereo, PCM 5.1 and
  per-format encoded tracks. The 5.1 tracks sound one channel per second,
  starting at front left.

### Epic U4 — Screens

All screens follow the Atrium handoff: tokens, the 72 px gutter, focus rings
by `outline`, no shadows.

**U4.1 — Movies (M).** ✅ Complete. Grid with sort (title, year, added, rating), filters
(unwatched, genre, 4K, HDR), A–Z jump, virtualized rows, artwork placeholders
while scraping.

**U4.2 — Movie detail (M).** ✅ Complete. Hero backdrop with scrims and the clear logo,
metadata row (year, runtime, certification, 4K/HDR pills), ratings, plot,
cast, versions picker, Play / Resume / Restart, mark watched, fix match.

**U4.3 — TV Shows (M).** ✅ Complete. Grid of series with unwatched-episode counts and
"Next up" ordering.

**U4.4 — Show detail and episodes (L).** ✅ Complete. Per the handoff's show-detail
screen: season tabs, an episode list with stills, titles, plots and progress,
the focused row in the accent surface, and specials last.

**U4.5 — Anime (M).** ✅ Complete. The same as Shows, plus: titles in the preferred
language, airing badge and next-episode date, Series/Films filter, and
AniList score.

**U4.6 — Home (M).** ✅ Complete. Rows: Continue watching (mixed), Next up (shows and
anime), Recently added (per section), and a featured hero.

**U4.7 — Search (M).** ✅ Complete. On-screen D-pad keyboard; results across all three
sections as you type; titles in any language for anime.

**U4.8 — Settings (M).** ✅ Complete. Sources, scraper keys and preferences (language,
anime title language, OMDb), playback (rate matching, HDR policy, audio),
appearance (theme, accent), library maintenance (rescan, unmatched list,
cache size), and About with attributions.

**U4.9 — Typing keys from a phone (S).** ✅ Complete. *As an owner I don't want to type
an API key with a D-pad.* Settings shows a LAN URL and QR code for a small
page where text fields can be filled from a phone. It is LAN-only and needs a
code shown on the TV.

### Epic R5 — Reliability

**R5.1 — Logs and diagnostics (S).** ✅ Complete. Structured logs to the journal; a
Settings page showing recent errors; `rpimc --diagnose` prints versions,
mounts, display state and the scrape queue.

**R5.2 — Soak test (S).** Eight hours of browsing and playback on neo
without a memory climb (Chromium and the backend measured hourly) or a
display failure.

With the kiosk service running, capture a baseline and hourly RSS samples
while browsing, playing SDR and HDR, and leaving the menu idle:

```sh
mkdir -p results
ssh neo.local 'sudo -n python3 -u -' < tools/soak.py > results/soak.jsonl
```

Review the completed run for memory growth, successful returns to the menu,
and any display failures observed on the TV or recorded by the collector.
Chromium RSS is the sum across its processes. During HDR handoff a sample
can have no Chromium RSS because cage is stopped.

**R5.3 — Backup (S).** ✅ Complete. Export and import of the database and settings
(secrets excluded) as one file.

---

## 7. Budgets (measured on neo, enforced by `tools/bench.sh`)

| What | Budget |
|---|---|
| Grid navigation, 4K output at scale 2, 1,500 movies | ≥ 55 fps, p99 ≤ 34 ms |
| Power-on to usable menu | ≤ 20 s |
| Play → first frame, SDR | ≤ 1.0 s |
| Play → first frame, HDR handoff | ≤ 1.5 s; end → menu ≤ 1.5 s |
| Scan of 1,000 movies over NFS (no scraping) | ≤ 2 min |
| First full scrape of 1,000 movies | ≤ 10 min |
| Backend RSS | ≤ 150 MB |

Run `tools/make-fixtures.sh` on the development machine to generate the
playback fixtures under `spike/fixtures/clips`. The set includes 4K60 SDR
HEVC, 1080p60 H.264 and VP9, 23.976 fps SDR, and 23.976 and 25 fps HDR10.
The 30-second clips give mpv time to settle before measuring drops. The
audio fixtures carry the same test tracks on both playback routes.

---

## 8. Milestones

| Milestone | Stories | Exit criterion |
|---|---|---|
| **M1 Watchable** | F0.1–F0.6, L1.1, L1.3, L1.4 (movies), U4.1, P3.1, P3.2 | Boots on neo, local movies in the grid with local art, SDR plays and resumes |
| **M2 Identified** | S2.1–S2.3, S2.7–S2.9, U4.2 | A real movie library is matched and looks complete |
| **M3 Series** | L1.4 (shows/anime), S2.4–S2.6, U4.3–U4.5 | TV and anime libraries matched, with episodes titled |
| **M4 Cinema** | P3.3, P3.4, P3.5–P3.8 | HDR, 24p and tracks behave like Atrium's best runs |
| **M5 Appliance** | L1.2, U4.6–U4.9, R5.1–R5.3 | Network shares, Home, Search, Settings; an 8-hour soak passes |

M1 deliberately has no scrapers: it proves the display stack and the dev
loop end to end in Rust before metadata work starts.

---

## 9. Risks and open questions

| Risk | Plan |
|---|---|
| 24p SDR inside cage: switching the output mode while Chromium runs | P3.4 tests it early in M4; the fallback is routing 24p SDR through the handoff too |
| `dmabuf-wayland` with software-decoded frames (H.264, VP9, AV1) | P3.1 verifies; `--vo=gpu-next` on Wayland is the fallback |
| 1.2 s of black around HDR | Accepted for v1. A cage patch exposing `wp_color_manager_v1` (wlroots 0.20 has the support) would remove the handoff; that is a post-v1 project |
| Anime season mapping accuracy | Fixture tests in S2.6; "details unavailable" over wrong titles; `series.json` overrides |
| Community anime id mapping changes format or disappears | Cache the last good copy; the scraper works without it (AniList-only metadata) |
| Provider terms and limits change | Limits are config; attribution in About; keys are the user's own |
| HLG and Dolby Vision behaviour | P3.7 |
| Bitstreaming through PipeWire on the Pi | P3.8 documents what works; PCM always works |
| Chromium memory over long uptimes on 4 GB | R5.2 soak; restart Chromium during idle if it climbs |

---

## 10. Progress

### M1 — 2026-11-03

Measured on neo (Pi 5, 4K TV, 4K output at scale 2):

| Check | Result |
|---|---|
| Grid with 1,500 cards (63 in the page), navigate benchmark | 58.2 fps, p95 17.4 ms, p99 34 ms, none over 50 ms |
| 4K60 HEVC SDR in cage | plays to the end, marked watched |
| 4K23.976 and 4K25 HDR10 via handoff | display released in 141–185 ms; BT2020_RGB, 12-bit, P030, TV at the clip's rate; plays to the end; cage back |
| Cage killed while running | restarted after 1 s |

Done: F0.1 (CI written but not yet run: no remote; `npm run dev` untested while the desktop's Node is broken), F0.2, F0.3 (`packaging/pi/install.sh`, run on neo: built the HDR player into /opt/rpimc-mpv and installed the service; a second run reports nothing to change), F0.4, F0.5, L1.1 (config only), L1.3 (movie names; episode and folder parsers come with M3), L1.4 (movies; no inotify yet, a 30-minute rescan instead), U4.1 (except A–Z jump and rating/genre, which need scrapers), P3.1 (4K60 HEVC verified; H.264 and VP9 in cage still to check on neo), P3.2. The HDR handoff from P3.5 works through the player, including `max bpc` 12 set by rpimc itself without root (BT2020_RGB, 12-bit, 4K@25 on neo).

`tools/bench.sh` on neo: 57.9 fps, p95 17.4 ms, p99 34 ms with 1,500 cards: PASS.

F0.6: `rpimc.service` is installed and enabled on neo and runs rpimc as the user with cage and Chromium; HDR through the service with /opt/rpimc-mpv: 4K@23.976, BT2020_RGB, 12-bit, P030, interface back after. Not yet measured: power-on to menu (≤ 20 s), which needs a reboot.

### M2 — in progress, 2026-11-03

Built and tested without provider keys (104 Rust tests, 15 UI tests):

- S2.1: `crates/scrape`: HTTP trait with live, replay and record
  implementations; per-provider pacing with pause on 429; errors sorted into
  auth / rate limit / transport / bad; credential redaction (fixture names
  ignore credentials entirely). Persisted `scrape_job` queue (schema v2) with
  backoff; a refused key disables that provider and tells the UI.
- S2.2: Kodi `movie.nfo` / `<file>.nfo` (XML or URL-only) imported as locked
  fields; an NFO TMDB id skips the search; an IMDb id goes through TMDB's
  find endpoint.
- S2.3: TMDB search (with year, then without), scoring with accent folding and
  apostrophe handling, auto-accept only with a clear lead; details, credits,
  certification by region, images (UI-language posters, text-free backdrops,
  clear logos). Two files with one TMDB id merge into one film, with an alias
  so a rescan keeps them merged. A 60-name corpus test (`crates/scrape/tests/corpus.tsv`)
  waits for fixtures: `cargo run -p rpimc -- record-fixtures` with a key.
- S2.7: OMDb IMDb / Rotten Tomatoes / Metacritic ratings, refreshed after 30 days.
- S2.8: fix-match dialog (search text and year, poster candidates); the match
  locks and refetches. An Unmatched filter on the grid stands in for the
  Settings list until M5.
- S2.9: originals in `~/.local/share/rpimc/art`, derivatives (card, hero,
  logo) in the cache, `sweep_art` removes what no film uses (not yet
  scheduled).
- U4.2: movie page with backdrop and scrim, logo or title, metadata pills,
  ratings, plot, credits, Resume / Start over / Play, version picker,
  watched toggle, Fix match, Refresh.

On neo: deployed; the database migrated to v2 with its films queued.

Left in M2: a TMDB key in `~/.config/rpimc/secrets.toml` (and optionally
OMDb), then recording the fixtures, checking the corpus bar, matching a real
library on neo, and scheduling the weekly art sweep.

### L1.2 network sources with zeroconf — 2026-11-03 (brought forward from M5)

- `crates/shares`: finds servers by DNS-SD (`avahi-browse`, `_nfs._tcp` and
  `_smb._tcp`), asks each for NFS exports (`showmount`, plus `path=` from NFS
  adverts) and SMB shares (`smbclient -L`). Shares named movies/films,
  tv/shows/series or anime become sources; NFS wins over SMB on the same host.
- `rpimc-mount`: root helper (sudoers rule for that binary only) that checks
  its arguments, derives `/media/rpimc/<host>/<share>` itself and mounts
  read-only, nosuid/nodev/noexec, soft NFS.
- Schema v3: sources have an origin (config or zeroconf) and an enabled flag;
  a zeroconf source is only scanned while it is a mount point, so a failed
  mount never marks a library missing.
- Scanner: zero-length files are skipped; yearless names end at their first
  release tag.
- `packaging/server/advertise-nfs.sh`: optional, publishes a server's NFS
  exports as `_nfs._tcp` services (run with sudo on the server).

On neo against freya: 16 shares found, movies/tv/anime mounted over NFS 4.2;
1,050 files in movies scanned in about 12 s; 954 films, 929 with a year.
freya has 2,664 zero-length video files (39 movies, 518 anime, 2,107 tv),
now ignored. tv and anime wait for M3's scanner.

Installed on neo by install.sh: /usr/local/libexec/rpimc-mount (root,
0755) and /etc/sudoers.d/rpimc-mount (0440, that binary only); after
unmounting everything, rpimc remounted all three through it and the rescan
found every film (missing 0). The helper refuses paths outside /media/rpimc.

Not done: SMB with a password (guest only so far); a Settings screen listing
discovered shares.

### M3 — in progress, 2026-11-03

Built (142 Rust tests, 19 UI tests):

- L1.3: `crates/library/src/episodes.rs` ports Atrium's anime/episode rules
  with all its cases, plus 20 names from freya: SxxEyy, 1x03, ranges, dates
  (kept alongside SxxEyy), absolute fansub numbering, numbers that lead the
  name ("21. The Path…") or sit mid-name ("Dragon Ball Z.131.DBOX…"),
  season folders ("Season 3", "Specials", "Dexter S05").
- L1.4: shows and anime scanned into series and episodes (schema v4). A
  series is the cleaned title of a top-level folder, so per-season release
  folders join one series; root files name their own series. Episode
  identity: s/e, absolute, air date, or file name. Local poster/fanart from
  any of a series' folders. Schema v5 records the name-rules version per
  source: improving the rules re-places every file on the next scan, keeping
  probes and play state.
- Episodes play through the same player as films (`Item`), with resume,
  watched at the end or 90%, and "next up" (an episode in progress, else the
  first unwatched after the last watched; specials last).
- U4.3/U4.5: Shows and Anime screens from the rail, on the poster grid
  (now generic): A–Z / Next up / Recently added, Unwatched / Unmatched.
- U4.4: series page after the handoff's show-detail screen: opens on the
  next episode's season with it focused, season chips, windowed episode
  rows (stills, codes, titles, progress), the action on the focused row
  only; W toggles watched on whatever is focused.

On neo against freya: tv 8,213 files → 56 series, 7,540 episodes in about
2.7 s (0.5% unnumbered: DVD extras); anime 7,118 files → 121 series, 5,959
episodes in about 3.2 s (7.5% unnumbered after the second rules pass:
films and extras inside series folders).

Series scrapers (schema v6):

- S2.5 AniList (no key): anime series are searched by folder title and
  scored over romaji, English, native and synonyms; a tie inside one sequel
  chain ("Love is War" / "Love is War?") goes to the first season. Sets the
  title (English, else romaji), native title, plot, genres, status, start
  date, format, score and next airing episode; the cover becomes the poster.
  Banners are 1900×400 strips and blur as a 16:9 backdrop, so they are not
  used. Airing series are re-queued hourly once their next episode has aired.
- S2.4 TMDB TV: search by title and first-air year, then the series (ids,
  certification, score, art) and only the seasons on disk; daily shows read
  seasons newest first to place dated episodes, which gain their numbers.
  TMDB's "Episode 5" placeholder names are dropped. Episode stills are only
  recorded: `/api/episodes/{id}/still` downloads one the first time a row
  shows it and caches a 320×180 copy.
- Series jobs share the film runner's retry, backoff and key-refused
  handling; `/api/series/{id}/refresh` queues one again. The art sweep now
  keeps series art and stills.
- UI: an anime Films filter (AniList format MOVIE; one-file films say
  "Film"), certification, score and status on the series page, a "Next:
  Episode 13 · Sat 8 Nov" pill with the genres, stills and TMDB runtimes in
  the episode rows.
- Fixed in passing: scene-style dated names (`Show.2024.03.05.Guest`) were
  read as S01E05 (name rules v2 re-places them).

On neo, AniList matched 106 of the 121 anime folders (88%) in about five
minutes at its 2.5 s pace, with no wrong matches found on review. Three rules
came from that run: a tie inside one sequel chain goes to the first season,
followed through entries that do not tie (Gintama, Kaguya-sama, Cells at
Work); a folder of more than three episodes never matches a film (Little
Witch Academia S01 had matched the 2013 short); and "English - Romaji"
folders match when both halves are titles of one entry, searching the first
half when AniList finds nothing for the whole (Erased, Patema Inverted). The
15 left are collections (Studio Ghibli, Tenchi Muyo complete), folders that
combine two names or add qualifiers (Railgun T, Jujutsu Kaisen 0 The Movie),
short names for longer titles (Mushoku Tensei, Hetalia), and a test folder:
work for fix-match. Two folders of one show (ERASED) are two series until
series merge by provider id, as films do.

Series merge and fix-match (schema v7):

- A provider id another series of the same kind has merges the two (two
  folders of one show, on one share or two): episodes move across, an
  episode both have keeps both files as versions, play state combines, and
  `series_alias` sends the old folder to the merged series on rescans. Only
  ids that apply can merge, so a provider never merges away a series whose
  match the owner locked. On neo the two ERASED folders became one.
- Fix match on the series page (with Refresh): the film dialog is now
  generic over search and choose. Anime search AniList (no key), ranked by
  the matcher's score; shows search TMDB. A choice locks the id, drops the
  old match's artwork, merges if another folder has that entry and
  refetches. Little Witch Academia S01 → the 2017 TV series on neo.

S2.6 anime episode mapping (schema v8–v9):

- The community list (Fribb/anime-lists, 7.5 MB, about 8,300 AniList
  entries with a TMDB id) loads into `anime_map` weekly; a download that
  fails or parses short keeps the last copy. Its first load re-queues every
  anime series.
- After an AniList match the sequel chain is walked only as far as the
  absolute numbers on disk reach (Spy x Family 01–25: one more request),
  and stored on the series. `anime_map::layout` places absolute episodes on
  TMDB: the list's season, its episode offset where given (Attack on Titan
  S3 part 2: 12), else the season's earlier cours added up (Spy x Family
  part 2 has no offset: S01E13–25). Entries without a season (One Piece)
  count through TMDB's seasons. The chain stops at an entry of unknown
  length, another show, or one the list lacks; what lies beyond is left
  undescribed.
- Folding: an absolute episode that lands on a season episode on disk
  becomes that episode (`episode_alias` keeps it there on rescans), files
  as versions. Only when every file of it sits in a folder named for the
  matched entry: the first run folded fansub "01"s from other seasons' and
  spin-offs' subfolders (Food Wars! Gou no Sara, DanMachi Sword Oratoria,
  Mob Psycho 100 III) into S01E01. Schema v9 undid every fold; name rules
  v3 re-placed the files and a re-placing scan now re-queues its series.
  The second run still folded "Attack On Titan (OVA)" and "Shokugeki no
  Souma (Season 5) … (Food Wars! Season 5)": the title test drops
  parentheses. Folders and files marked OVA/OAD/ONA/special/movie, or
  naming a season other than 1, no longer fold; a folder naming its season
  twice is that season (name rules v4); and a rules change drops the
  source's folds before re-placing, to rebuild them.
- The TMDB step applies the same folder test to absolute episodes, so a
  slot shared by several seasons' "13" (Mob Psycho 100 with its "II" and
  "III" subfolders) stays undescribed.
- On neo: 101 of 116 anime series matched (five pairs merged by AniList
  id), 90 of them with a TMDB show from the list; four chains walked past
  their first entry (Spy x Family, Mob Psycho 100, Tokyo Ghoul, Mobile Suit
  Gundam); 68 episodes folded in five series (Mushi-shi, Haikyuu!!, ERASED,
  Violet Evergarden, Blue Submarine No. 6), each a second release of the
  same season, spot-checked by file path. Roman-numeral season folders
  ("Mob Psycho 100 III") are not yet read as seasons.
- With a TMDB key: the seasons needed are fetched once each; a part whose
  first episode's TMDB air date is more than 60 days from AniList's start
  date is skipped (no details rather than a cour's worth of wrong titles);
  TMDB's backdrop and logo fill anime series pages.
- Not done: AniList entries for "Season N" folders (season folders keep
  their own numbers, which follow TMDB/TVDB in practice), `series.json`
  overrides, and the 20-series fixture set (6 cases from real list rows so
  far); per-season folders matched to different AniList entries of one
  show stay separate series.

Local overrides and settings:

- `series.json` (Atrium's keys: `title`, `tmdb_id`, `anilist_id`,
  `numbering`; zero ids mean none, `id` is ignored), Kodi `tvshow.nfo`
  (title, plot, premiered, `<uniqueid>` tmdb/anilist/imdb) and folder-name
  tags (`{tmdb-1399}`, `[tmdbid-1399]`, `{anilist-21}`, `{imdb-tt…}`) are
  read from every top folder of a series before any provider, per field in
  that order, and applied as locked fields: a pinned id skips the search.
  Anime pin AniList ids; their TMDB show stays the community list's.
- `"numbering": "absolute"` on a show places its running count on TMDB's
  seasons by their lengths ("Show - 10" with a nine-episode first season is
  S02E01).
- A subfolder named for its series plus a numeral is that season ("Mob
  Psycho 100 III", "… 2nd Season"); only beside the series' own title, so
  "Lupin III" and "After War Gundam X" stay titles (name rules v5).
- `[scrape] anime_titles` = english / romaji / native, each falling back to
  the others (unset: English for an English `language`, else romaji);
  changing it re-titles every anime on the next start. The shipped sample
  config is now parsed by a test.
- Episode NFOs (`<file>.nfo`, the first `<episodedetails>`): title, plot
  and air date, kept from providers by `episode.local` (schema v10);
  TMDB still adds the still and runtime.
- Overrides no longer wait for a provider: a 'local' series job reads
  them, queued by the scan for any series with new or changed files (and
  once for every series by the migration); a pinned id queues the provider.
  On neo the first pass over 172 series took 16 s; freya holds no NFOs or
  series.json.
- Shows: TMDB's next episode to air feeds the series page's airing label
  and the hourly re-check once it has aired; running shows (not Ended or
  Canceled) are fetched again weekly (S2.4).
- Series jobs report as `series:<provider>` in `matching` events, so the
  Movies page's count is films only.
- Not done: season NFOs (nowhere to show a season's title or plot yet),
  `series.json` `id` (two same-titled folders stay one series), and writing
  series.json back.

Left in M3: TMDB TV and anime titles against the real library (needs the
key); collection folders ("Mobile Suit Gundam Complete Collection",
"Studio Ghibli") merge into one series until matched or split by
series.json; anime films (Akira) show as one-episode series until AniList
says they are films.

### Plan audit — 2026-12-26

- F0.1: the production bundle served from Rust and the Vite dev server both
  worked on macOS, including the development WebSocket proxy. The same Play
  API started desktop mpv in a window. The most recent upstream CI run
  passed Rust, web and Pi cross-build.
- S2.1 and S2.7: the fixture recorder is available as `tools/record-fixtures`,
  pauses stay provider-specific, and OMDb reserves its configured allowance
  in SQLite before sending requests. The live TMDB corpus still needs a key
  and recorded responses. The recorder stages raw responses in a temporary
  directory and publishes only scoring fields. The strict replay command
  reports missing recordings as a failure.
- U4.1 and U4.3–U4.7: the movie grid has rating sort, genre filter and A–Z
  jump. Home brings movies and episodes together and Search uses the D-pad
  keyboard or physical text input, including AniList's title aliases.
  Browser checks covered Home, keyboard search in Latin and Japanese
  scripts, restoring the detail page after a reload, and A–Z jump.
- `neo.local` did not resolve from the development machine during this
  audit, and its last known address was unreachable. Prior Pi measurements
  are listed above. The hardware criteria without a recorded pass remain open.

- L1.1 and L1.4: Settings adds folders and shows scan health. Filesystem
  notifications rescan local sources, and scheduled network scans continue.
  Verified source management, sidecar updates and artwork through the local API.
- S2.2 and S2.4–S2.6: movie and season NFOs work offline, `series.json` stable
  IDs survive folder renames, TMDB episode groups support alternate order,
  and files covering a range link every episode. AniList season folders and
  explicit season pins drive mapping. The twenty-series fixture uses
  Fribb IDs, AniList counts and dates, and TMDB season counts. It includes a
  split-cour offset corrected by air date, and rejects a conflicting date.
- S2.8–S2.9 and U4.8–U4.9: Settings exposes unmatched titles, cache size,
  playback and metadata preferences, and one-time phone pairing. Artwork
  redirects to content-addressed URLs with immutable caching. A weekly sweep
  is persisted in SQLite. Settings writes provider keys to the separate
  secrets file with mode 0600. Scraper and player preferences apply at restart.
- R5.1 and R5.3: `rpimc --diagnose` reports the display, mounts, versions and
  scrape queues. Settings shows recent warnings and errors. `rpimc backup
  export <archive>` creates one archive containing the SQLite snapshot and
  config. `rpimc backup import <archive>` restores to the selected config
  and database paths while rpimc is stopped. Verified against an isolated
  library, including the live-library lock and SQLite integrity check.

- F0.6: the HTTP listener serves the kiosk entry point before cage launches.
  The loopback listener stays available while a configured LAN address is
  absent. The installer includes the system CA bundle required by the HTTP
  client. Integration tests exercise a delayed UI build, cage restart after
  a browser exit, the UI readiness report and SIGTERM shutdown. Power-on
  timing and console recovery still need neo.
- Playback: the Pi cross-build includes evdev input during handoff, a shared
  mpv key map, a D-pad track and chapter menu, a software-codec Wayland
  output, SDR refresh-rate matching, and an HLG-to-SDR route. The HDR route
  selects the HDR10 base layer for Dolby Vision 8.1. Schema v17 refreshes
  stored profile 8 probes to identify the SDR and HLG base layers as well.
  The updated HDR mpv patch takes the next episode's DRM mode from the
  playlist and reinitializes video output in the same process when it
  changes. An existing Pi install needs `tools/deploy.sh --install` to
  rebuild its HDR player for per-episode HDMI refresh changes.
- P3.7: a headless run with real mpv refused a generated Dolby Vision 5
  clip before launch, then played generated 25 and 23.976 fps Dolby Vision
  8.1 episodes in one process. Both reported BT.2020 non-constant luminance
  and PQ after filtering. HDMI mode switching and black gaps on neo are
  covered by P3.5.
- Local fixture verification covered all eight playback clips. ffprobe
  confirmed their codecs, sizes, rates and HDR10 metadata. Decoding the
  six audio tracks confirmed the expected stereo and 5.1 channel order
  for PCM and each encoded format. A local scan indexed eight distinct
  titles, including each audio fixture. HDMI playback remains an on-device
  check.
- R5.2: `tools/soak.py` samples the running service and checks its health
  and journal. An ARM64 Linux systemd fixture exercised hourly sampling
  at a shorter interval, SDR and HDR playback events, a compositor handoff,
  and reporting a display failure. It counted a renderer with a renamed
  process name, and the event parser recognized an actual rpimc playback
  on the desktop. The eight-hour run still needs neo.
- Network sources: the Linux helper supports an unprivileged `xs mount
  --serve-only` loopback export from `[[shares.xsync]]`. rpimc keeps the xs
  stdin pipe open for the lifetime of the mount and unmounts before closing
  it. A timed stat and bounded walk protect the scanner from stale mounts.
  Verified on ARM64 Linux with NFS 4.2, SMB 3.1.1 and the real xsync NFSv3
  loopback server against a local fixture endpoint. rpimc scanned all
  three sources, read a UTF-8 filename through SMB, and removed its xsync
  mount on SIGTERM. The helper rejected a public NFS address, and the
  NFS and SMB mounts rejected writes.
- HDMI audio can request AC-3, E-AC-3, DTS or TrueHD passthrough. mpv's
  [audio negotiation](https://github.com/mpv-player/mpv/blob/master/player/audio.c)
  retries PCM when the sink rejects passthrough. HDMI PCM and passthrough
  measurements still need the Pi and its TV or receiver.

- P3.3: played a synthetic MKV on desktop mpv and verified the embedded ASS
  subtitle rendered alongside the themed D-pad menu. The menu exposed
  audio, subtitle, subtitle delay and chapter controls.

- P3.2: desktop playback saved and restored a position above 30 seconds,
  marked a film watched as the credits chapter began, and marked both
  episodes from a single range file watched before advancing to the next
  episode in the same mpv process.
- Final local checks passed for Rust formatting, Clippy, the Rust suite,
  the web build and 22 web tests, and the ARM64 Pi cross-build. Desktop
  browser and mpv smoke checks passed. The TMDB movie corpus was skipped
  because recorded responses are absent.
### Files: browse a server's folders — 2026-12-29

- Files in the rail lists every share zeroconf found (not only those named
  movies, tv or anime), mounts one when it is opened, and browses its folders
  (folders first, natural order, windowed rows). Any video plays, resumes and
  toggles watched (W).
- A file the library also holds plays as its film or episode, even through
  another export (`/mnt/raid6/movies/x` and the `movies` share), so resume and
  watched agree. Other files keep theirs in `loose_file` (schema v19).
- `rpimc_shares::Network` holds the found shares and does the mounting.
  Paths from the API must stay inside the share, links included.
- Discovery retries after 5 s, doubling up to `every_minutes`, while it finds
  nothing or a mount fails: at power-on the network or the server may be
  late. Opening Files searches at once.
- Fixed: the movie and series grids and the series page lost focus whenever
  the library refreshed, so after every episode.
- Tested on a desktop with Avahi and bind mounts standing in for NFS. Still
  to check on neo: the real NFS mount of `/mnt/raid6`, and power-on to menu.
- Not done: two exports of one server with the same last folder name share a
  mount point, so only the first is shown (logged).

### Playback by codec and TV mode — 2026-12-30

Written for a Pi 4 and kept for the Pi 5, which is the target again. Tested
without a Pi; everything here is still to check on neo.

- SDR arguments follow the codec. `dmabuf-wayland` takes only
  hardware-decoded frames and `--hwdec=drm` is HEVC only, so H.264 could not
  show. 8-bit H.264 up to 1080p uses the Pi 4's decoder
  (`v4l2m2m-copy`, falling back to software); 10-bit H.264, VP9 and AV1 are
  software. The Pi 5 has no H.264 decoder, so there all H.264 is software.
  All three draw with `--vo=gpu`.
- Menus stay at 4K60, scale 2 (section 1); 1080p60 at scale 1 is a setting for
  1080p TVs and the Pi 4.
- P3.4: the TV switches to the film's size class and rate (or a multiple)
  before playback and back after, from the modes `wlr-randr` lists. The HDR
  handoff picks its mode the same way: it used the film's own size before,
  which no TV has for cropped films (3840x1608).
- 4K60 needs `hdmi_enable_4kp60=1` on a Pi 4, which install.sh does not set
  (more heat); without it 4K60 films play at 1080p60.
- Built on the 26 December work, which already kept a dropped Play request
  from leaving the screen black and reads remotes during the handoff.

### First run on neo with freya's shares — 2026-12-30

freya was on Wi-Fi (28–36 Mbit/s). No decode drops in H.264 8- and 10-bit
1080p (software), HEVC 10-bit 1080p, 4K HEVC SDR and 4K HDR10. Menus at
1080p60: 60 fps, p99 17.4 ms. From that run:

- Probing 17,621 files took the bandwidth films needed. Probes now stop while
  anything plays and go on after.
- A film on a share gets 15 s, not 8, to give its details before it plays
  without them (wrong refresh rate, software HEVC, no HDR).
- The TV listed PQ but not BT.2020 (HDMI UHD Color off), and mpv then sent HDR
  frames unmarked. HDR uses the handoff only when the EDID offers both, and is
  tone-mapped to SDR in cage otherwise. 4K tone mapping is still to measure.

Second run, same day: 1080p had no pauses over Wi-Fi with the probes held, and
10-bit anime started in 2.2–2.6 s. Tone mapping 4K HDR with `gpu-next` dropped
993 of 1,446 frames at 4K, 301 of 444 at 1080p; `--vo=gpu --profile=fast` at
1080p dropped none (18 s). So:

- Tone-mapped films use `--vo=gpu --profile=fast` and a 1080p mode.
- A share's scan fails after 110 s without a new entry, not 110 s in all; it
  holds while a film plays; and a share that still answers keeps its health.

### Servers with several addresses — 2026-12-30

freya got a cable whose port had an address neo couldn't reach, and every
lookup of `freya.local` gave that one. Discovery now asks for all of a host's
addresses with its own mDNS query, adds the adverts', and uses the first that
accepts a connection. `rpimc-mount` takes that address as an optional last
argument, so run `install.sh --no-mpv` once after deploying to replace the
installed helper. A share mounted from an address that has stopped answering
is mounted again from the one that does.
