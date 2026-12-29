# rpimc backlog

Written 2026-12-28 from a review of the repository at `22465e7`. It covers
three goals, in this order. Section 1 describes that commit; finished items are
marked **Done** in the tables:

1. Make rpimc a project a stranger can find on GitHub, install on a Pi 5 and use.
2. Close the gap to Jellyfin and Plex.
3. Add games: NES, SNES, Game Boy, GBA, DS, N64 and PlayStation.

[`plan.md`](plan.md) stays the record of v1's design and measurements. Its unfinished
stories are listed in section 4 by their existing ids and are not restated.
New work has new prefixes (`SHIP`, `APP`, `LIB`, `USR`, `PLAY`, `NET`,
`GAME`, `MORE`).

**Priority:** P0 blocks a public release. P1 is needed for 1.0. P2 is
parity that can follow 1.0. P3 is optional.
**Size:** S ≤ 1 day, M ≤ 3 days, L ≤ 1 week, XL more than a week (split
before starting).

---

## 1. Where the project stands

| Area | State |
|---|---|
| Backend | 9 Rust crates, about 14,000 lines. Library, scanner, name rules, TMDB / AniList / OMDb scrapers, job queue, mpv player with SDR and HDR routes, cage supervisor, zeroconf share mounting. |
| UI | SolidJS, about 2,300 lines. Movies, Shows and Anime grids, movie and series pages, fix-match. Home and Settings are rail items with no screen behind them. No Search. |
| Verified on hardware | 4K60 HEVC SDR in cage, 4K HDR10 handoff at 12-bit, 58 fps grid with 1,500 cards, 16,000 files scanned from NFS. |
| Milestones | M1 done. M2 and M3 built; both wait for a TMDB key to check a real library. M4 (tracks, 24p, audio) and M5 (Home, Search, Settings, reliability) not started, except the HDR handoff and network shares. |
| Tests | 142 Rust and 19 UI tests per `plan.md`. The 60-name TMDB corpus test skips itself: no fixtures are recorded. |
| Repository | No README, no LICENSE, no releases. CI is defined; `plan.md` says it has never run. I could not check GitHub (no `gh` on this machine). |

What a stranger would hit today, in order:

1. Nothing explains what the project is or what hardware it needs.
2. No licence, so nobody may legally use or contribute to it.
3. Installing means cross-building on a second Linux machine and running
   `tools/deploy.sh`, which defaults to `neo.local`. `install.sh` expects
   the binaries that script copied.
4. Sources and keys are set by editing TOML over SSH.
5. The API listens on `0.0.0.0:8787` with no authentication.
6. The workspace does not build on Windows or macOS (`tokio::signal::unix`,
   `drm`, `rustix`, no `cfg` gates), so the "develop on a desktop" loop is
   Linux-only.

---

## 2. Decisions to make first

These change the shape of the backlog. Each has my recommendation.

| # | Decision | Recommendation |
|---|---|---|
| D1 | **Licence.** rpimc starts mpv and RetroArch as child processes and links neither, so any licence is possible. `overlay-hdr.patch` is a change to mpv and stays under mpv's licence either way. | GPL-3.0-or-later if forks should stay open, which is the norm for media centers (Kodi, Jellyfin). MIT OR Apache-2.0 if reuse matters more. Pick before the first public push; changing later needs every contributor's consent. |
| D2 | **What "parity with Jellyfin/Plex" means.** They are servers that stream to many clients. rpimc is a player with a library, closer to Kodi. | Reach parity as a *player and library* first (sections 5–8), then add a server mode that streams to browsers and phones (section 9). Do not build native TV apps; see NET-9 for the alternative. |
| D3 | **Transcoding.** The Pi 5 has no hardware video encoder. Software H.264 on its CPU manages about one 720p–1080p stream. | On a Pi: direct play and remux only, with audio transcoding. Full transcoding only when the server runs on a PC or NAS with VAAPI, QSV or NVENC (NET-1, NET-4). Say so in the README. |
| D4 | **Emulation engine.** | RetroArch with libretro cores, started by the backend as `plan.md` section 2 already expects. One process model, one controller-mapping system and one save-state format for all seven systems. GAME-1 decides whether it runs inside cage or through the handoff. |
| D5 | **Name.** "rpimc" ties the name to one board, and the phone project is already "mpimc". | Decide before the README and release artifacts exist. Not blocking otherwise. |
| D6 | **Supported hardware.** | Tier 1: Pi 5 (4 and 8 GB) on Raspberry Pi OS Trixie. Tier 2, best effort: any Linux desktop in `display.mode = "none"`. Everything else unsupported until someone tests it. |

---

## 3. Release train

| Release | Theme | Contains | Exit criterion |
|---|---|---|---|
| **0.1 Public alpha** | A stranger can install it | SHIP P0 items; M2 and M3 leftovers | From a fresh Pi OS image and the README alone, a tester has movies and shows playing in under 30 minutes |
| **0.2 Cinema** | Playback is complete | `plan.md` M4; PLAY-1 to PLAY-5; APP-1 | Tracks, subtitles, 24p and receiver audio work from the remote |
| **0.3 Appliance** | No SSH after install | `plan.md` M5; APP-2 to APP-9; USR-1 | Setup, sources, keys, Wi-Fi, Bluetooth and updates all happen on the TV or a phone |
| **0.4 Games** | Seven systems | GAME P1 items | Every system launches from the grid with a controller, saves and resumes |
| **0.5 Library parity** | What Jellyfin users expect of a library | LIB P1 items; USR-2, USR-3 | Collections, playlists, subtitle download, intro skip, profiles |
| **0.6 Server** | Watch away from the TV | NET P1 items | A phone on the LAN browses and plays; a film whose audio the phone cannot decode still plays |
| **1.0** | Stable | SHIP P1 items; R5.2 soak; upgrade tests | Upgrades from 0.5 keep the library; 8-hour soak passes; flashable image published |

GAME-1 (the RetroArch spike) should run during 0.2. If it shows that games
need a change to how the display is handed over, that is cheaper to learn
before APP and PLAY build on the current design.

---

## 4. Carried over from plan.md

Unfinished stories keep their ids. Acceptance criteria are in `plan.md`
section 6.

| Id | What is left | Release |
|---|---|---|
| F0.1 | CI run on GitHub; `npm run dev` checked | 0.1 |
| F0.6 | Power-on to menu measured (budget 20 s) | 0.1 |
| S2.3 | Record TMDB fixtures so the corpus test asserts; match a real library with a key | 0.1 |
| S2.4, S2.6 | TMDB TV and anime episode titles against the real library; the 20-series fixture set (6 cases so far) | 0.1 |
| S2.9 | Schedule the weekly art sweep; show cache size | 0.1 |
| M3 notes | Collection folders merge into one series; anime films show as one-episode series; season NFOs; `series.json` `id` | 0.1 |
| P3.1 | H.264 and VP9 in cage checked on the Pi | 0.2 |
| P3.3 | OSD, audio and subtitle selection, chapters, ASS rendering | 0.2 |
| P3.4 | Refresh-rate matching in cage | 0.2 |
| P3.6 | Input during the handoff (evdev, CEC, gamepad) | 0.2 |
| P3.7 | HLG, Dolby Vision profile 8, up-next between two HDR episodes | 0.2 |
| P3.8 | PCM 5.1 and bitstreaming through PipeWire | 0.2 |
| L1.1 | Sources editable in Settings, with health | 0.3 |
| L1.2 | SMB with a password; discovered shares listed in Settings | 0.3 |
| L1.4 | inotify for local sources | 0.3 |
| U4.1 | A–Z jump; rating and genre sort and filter | 0.3 |
| U4.6 | Home | 0.3 |
| U4.7 | Search | 0.3 |
| U4.8 | Settings | 0.3 |
| U4.9 | Typing keys from a phone | 0.3 |
| R5.1 | Diagnostics page and `rpimc --diagnose` | 0.3 |
| R5.2 | 8-hour soak | 1.0 |
| R5.3 | Backup and restore | 0.3 |

---

## 5. SHIP — a shippable GitHub project

| Id | Pri | Size | Item | Done when |
|---|---|---|---|---|
| SHIP-1 | P0 | S | **Licence and notices.** Apply D1. Add `LICENSE`, a `NOTICE` covering the Archivo fonts (OFL), `overlay-hdr.patch` (mpv's licence) and the design files. Set `license` in every `Cargo.toml` and in `package.json`. | A licence scanner reports one project licence and no unknowns |
| SHIP-2 | P0 | M | **README.** What it is, a screenshot of each screen, a short clip of navigation, hardware and OS requirements, what works and what does not, quick start, the transcoding limit (D3), provider attribution. | Someone who has never seen the project can say what it does and whether their hardware runs it |
| SHIP-3 | P0 | S | **Done. Remove personal references.** The tools take the Pi's address from `PI` with no default; tests and comments use example hosts; home-directory paths and the username are gone. | The development machines are named only in `plan.md`'s dated notes, where they are explained |
| SHIP-4 | P0 | S | **Done. Repository layout.** `plan.md`, this file and the spike are under `docs/`; the spike's second copies of the fonts, the mpv patch and its build script are gone. | One copy of each binary asset on `main` |
| SHIP-5 | P0 | S | **CI green.** Confirm the three jobs pass on GitHub. Add a README badge, `cargo-deny` (licences and advisories), `npm audit`, Dependabot, and pin actions by commit. | A pull request from a fork gets a pass or fail within 10 minutes |
| SHIP-6 | P0 | M | **Release pipeline.** A `v*` tag builds the aarch64 binaries with `cargo pi`, the web bundle and `packaging/` into one tarball with SHA-256 sums, attached to a GitHub Release. The version comes from the tag. Add `CHANGELOG.md`. | Tagging `v0.1.0` yields a downloadable, checksummed tarball with no manual step |
| SHIP-7 | P0 | M | **Install from a release.** `install.sh` fetches a release tarball (or takes a local one), verifies it and installs to `/opt/rpimc` with config in `~/.config/rpimc`. It no longer depends on `deploy.sh` having run. Add `--uninstall`. `deploy.sh` becomes a developer tool only. | On a fresh Trixie Lite image: download, run one script, reboot, the menu appears |
| SHIP-8 | P0 | M | **Prebuilt HDR player.** Building patched mpv takes several minutes on the Pi and can fail. CI builds it for aarch64 Trixie and attaches it to the release; `mpv-build.sh` stays as the fallback. | Install without `--build-mpv` takes under 5 minutes and HDR works |
| SHIP-9 | P0 | M | **API not open to the LAN by default.** Listen on loopback unless LAN access is turned on. When on: a pairing code shown on the TV issues a token; state-changing routes and the WebSocket check it and the `Origin` header. Covers U4.9's "needs a code". | A browser on another machine gets 401 without pairing; a page on another origin cannot start playback |
| SHIP-10 | P0 | S | **Config reference.** Every key in `config.toml` and `secrets.toml` documented from the structs, with the Pi sample. How to get a TMDB key. | Each `deny_unknown_fields` struct field appears in the doc; a test fails when one is missing |
| SHIP-11 | P0 | S | **Community files.** `CONTRIBUTING.md` (dev loop, tests, fixture recording, commit style), issue forms for bugs and hardware reports, `SECURITY.md`, a code of conduct, repository topics and description. | GitHub's community checklist is complete |
| SHIP-12 | P1 | M | **Develop without a Pi.** Gate `display` and `mount-helper` to Linux and stub them elsewhere so `cargo test` runs on macOS and Windows, or ship a devcontainer and say Linux/WSL2 is required. Add a small sample library generator (the spike's `make-fixtures.sh`) so the UI has content. | A new contributor reaches a populated grid in a browser in under 15 minutes |
| SHIP-13 | P1 | M | **Troubleshooting and hardware notes.** CMA, HDMI cables and 12-bit, TVs that reject modes, audio devices, NFS exports, what the logs mean. `rpimc --diagnose` output pasted into bug reports (R5.1). | The bug form asks for `--diagnose` output and the doc explains each section |
| SHIP-14 | P1 | M | **Upgrade safety.** A test opens a database from every released schema version and migrates it. The updater (APP-8) backs up the database first. A downgrade refuses to start with a clear message. | CI holds a fixture database per release |
| SHIP-15 | P1 | L | **Flashable image.** A Pi OS Lite image with rpimc installed, built in CI (`rpi-image-gen` or `pi-gen`). Wi-Fi and first-run setup happen on the TV (APP-2). | Flash, boot, set up with a remote; no keyboard or SSH |
| SHIP-16 | P1 | S | **Provider terms.** TMDB logo and notice in About, AniList and OMDb credits, and a check that the committed fixtures hold only ids, titles and dates. | About screen matches TMDB's attribution rules |
| SHIP-17 | P2 | M | **Docs site.** mdBook or similar on GitHub Pages: install, configure, library naming, games setup, API. | Linked from the README |
| SHIP-18 | P2 | M | **Screenshot and bench in CI.** Playwright renders each screen with the sample library and attaches images to pull requests; the frame benchmark runs headless as a regression check. | A layout-breaking change is visible in the pull request |
| SHIP-19 | P2 | S | **Pi 4 report.** Try the install on a Pi 4 and record what works. | README hardware table has a tested row or an explicit "does not work" |

---

## 6. APP — the appliance

Things a box under a TV must do that a development build does not.

| Id | Pri | Size | Item | Done when |
|---|---|---|---|---|
| APP-1 | P1 | M | **TV remote over HDMI-CEC** in the UI and during playback, not only in the handoff (P3.6). Check whether the kernel's CEC remote passthrough already delivers arrow keys to Chromium; if not, bridge it. One key map shared with mpv and games. | The TV's remote navigates, plays, pauses and goes back in every screen and both playback routes |
| APP-2 | P1 | L | **First-run setup** on the TV: language, network (APP-3), add sources from discovered shares or a path, enter the TMDB key from a phone (U4.9), start the first scan. Shown when there is no config. | A fresh install reaches a scanned library without a config file being edited |
| APP-3 | P1 | M | **Network settings.** Wi-Fi scan and join, wired status, IP address shown. Through NetworkManager's D-Bus API. | Joining a WPA2 network from the remote works |
| APP-4 | P1 | M | **Bluetooth pairing** for controllers, remotes and headphones (BlueZ over D-Bus). Needed before games. | An 8BitDo or DualSense pad pairs and reconnects after a reboot |
| APP-5 | P1 | M | **Gamepad navigation in the UI.** The spike had it; `web/src` does not. Port it with the same repeat and acceleration as the keyboard. | A pad drives every screen; the footer hints show pad buttons when a pad was the last input |
| APP-6 | P1 | S | **Power.** Shutdown, reboot and restart-rpimc from Settings; TV standby and wake over CEC; display sleep after idle; dimmed idle screen. | The TV turning off pauses playback; an idle Pi stops driving the panel |
| APP-7 | P1 | S | **Errors the viewer can read.** Playback failures, unreachable shares and refused keys show on screen with the next step. Today some only reach the journal. | Pulling the network cable during a scan and during playback shows a message and recovers |
| APP-8 | P1 | M | **Self-update.** Check GitHub Releases, show the changelog, download, verify, swap and restart, keeping the previous version for rollback. | 0.x to 0.x+1 from Settings, and back |
| APP-9 | P1 | S | **System page.** Temperature, throttling (`vcgencmd get_throttled`), free memory and disk, versions of mpv, ffmpeg, cage and Chromium. Warn on under-voltage or thermal throttling. | A Pi without a cooler shows the warning during a 4K film |
| APP-10 | P2 | M | **User themes.** A themes folder under the config directory, picked in Settings, with the token list documented. The two built-in themes move to that format. | Dropping a CSS file in the folder adds a theme without a rebuild |
| APP-11 | P2 | M | **Languages.** UI strings extracted; metadata language already exists in config. | A second language ships |
| APP-12 | P2 | M | **Phone as remote.** The paired phone page (U4.9) gains a D-pad, a text field for search, and now-playing with seek. | Search can be typed on a phone while the TV shows results |

---

## 7. PLAY — playback parity

Beyond `plan.md` P3.1–P3.8.

| Id | Pri | Size | Item | Done when |
|---|---|---|---|---|
| PLAY-1 | P1 | S | **External subtitles.** `.srt`, `.ass` and `.sub` beside a file, with language and forced/SDH tags read from the name, listed with embedded tracks. | `Film.en.forced.srt` shows as "English (forced)" |
| PLAY-2 | P1 | S | **Track preferences.** Preferred audio and subtitle languages, "subtitles only when audio is foreign", original-language audio for anime, remembered per series. | A dual-audio anime series keeps Japanese audio with English subtitles across episodes |
| PLAY-3 | P1 | M | **Queue and up next.** Play a season from an episode, shuffle, the 10-second countdown from `plan.md` 5.2, "still watching?" after several episodes. | Episodes chain without returning to the menu, in both routes |
| PLAY-4 | P1 | M | **Skip intro and credits, from chapters.** Chapters named Intro, OP, ED, Credits or Preview offer a skip button; credits start marks watched (already in the plan). | A release with named chapters shows Skip Intro at the right time |
| PLAY-5 | P1 | S | **Playback controls.** Speed, audio delay, subtitle delay, size and position, aspect and zoom. | All reachable from the OSD with a remote |
| PLAY-6 | P2 | L | **Skip intro by detection.** For files without chapters: compare audio fingerprints across a season (chromaprint) as an idle-time job; store the ranges. | 90% of a test set of 10 seasons get a correct intro range and none get a wrong one |
| PLAY-7 | P2 | L | **Seek previews.** Thumbnails every 10 s, generated at idle with a limit on CPU and disk, shown by the OSD while seeking. | Seeking shows frames; generation never runs during playback |
| PLAY-8 | P2 | M | **HDR on SDR TVs.** `route.rs` now plays HDR untouched in the compositor when no handoff is configured. Tone-map instead, and measure whether the Pi's GPU keeps up at 4K. | An HDR film on an SDR TV has correct colour, or a note says to prefer the SDR version |
| PLAY-9 | P2 | S | **Trailers and extras.** Local `-trailer` files and `Extras/` folders are skipped by the scanner today; list them on the detail page. | A film's extras play from its page |
| PLAY-10 | P3 | XL | **HDR without the handoff.** A cage build exposing `wp_color_manager_v1`, removing the black gap (`plan.md` section 9). | HDR starts in under 1 s with the UI still running |
| PLAY-11 | P3 | M | **Online trailers** through mpv and yt-dlp. Fragile; off by default. | — |

Not planned: Dolby Vision profile 5 (no path on this hardware), 3D, and
Dolby Vision dynamic metadata output.

---

## 8. LIB and USR — library and user parity

### LIB — library features

| Id | Pri | Size | Item | Done when |
|---|---|---|---|---|
| LIB-1 | P1 | M | **Collections.** TMDB's collection is already stored per film; group them, with a collection page and artwork. Local collections from a folder or NFO `<set>`. | The Alien films appear as one collection in release order |
| LIB-2 | P1 | M | **Favourites, watchlist and playlists.** Per profile; playlists mix films and episodes. | A playlist plays through in order |
| LIB-3 | P1 | M | **Browse by genre, decade, studio, person.** A person page lists what the library holds with them. Filters combine. | Selecting a cast member on a film opens their other films |
| LIB-4 | P1 | M | **Metadata editor.** Edit title, year, plot and sort title; choose among the provider's posters and backdrops; fields lock on edit (the rule exists). | A poster changed on the TV survives a refresh |
| LIB-5 | P1 | M | **Subtitle download.** OpenSubtitles with the owner's account; match by file hash, then by title; saved beside the file or in the data directory when the share is read-only. | A film without subtitles gets a synced English track in three presses |
| LIB-6 | P1 | S | **Missing and upcoming episodes.** Seasons on disk show episodes that are absent, greyed out; a calendar row of episodes airing this week. | A season with a gap shows the gap |
| LIB-7 | P1 | M | **Other videos.** A source kind with no scraping: folders as shelves, thumbnails from the file. For home videos, concerts and courses. | A folder of camera clips browses and plays |
| LIB-8 | P1 | M | **Import watched state.** From a Jellyfin or Plex server (API), a Kodi database, or Trakt, matched by provider id. | A migrating user's watched flags and resume points arrive after one import |
| LIB-9 | P2 | M | **Trakt and AniList sync.** Scrobble on stop; pull watched state on a schedule. | Watching on rpimc updates the Trakt history |
| LIB-10 | P2 | M | **More providers.** fanart.tv for logos and clear art; TVDB behind the existing provider trait for shows whose TMDB order is wrong. | A provider is added without touching the job runner |
| LIB-11 | P2 | S | **Library reports.** Duplicates, unmatched, files that failed to probe, low-quality versions, zero-length files. | Settings lists each with a count |
| LIB-12 | P2 | S | **NFO and artwork export.** Write Kodi-style NFOs and posters beside files for writable sources, so the library moves to other software. | Kodi reads an exported library without scraping |
| LIB-13 | P3 | M | **Recommendations.** "More like this" from TMDB's similar list filtered to the library; a "because you watched" row. | — |

### USR — people

| Id | Pri | Size | Item | Done when |
|---|---|---|---|---|
| USR-1 | P1 | M | **Profiles in the schema.** Play state, favourites and preferences keyed by profile, with one default profile. Do this in 0.3: every release without it makes the migration larger. | Two profiles keep separate resume points |
| USR-2 | P1 | M | **Profile picker and PIN.** Chosen at start or from the rail; optional PIN. | Switching takes two presses |
| USR-3 | P1 | M | **Parental limits.** A profile's highest certification and allowed libraries; unrated items hidden for limited profiles. | A child profile cannot see or search an R-rated film |
| USR-4 | P2 | M | **Accounts for remote clients.** A login per profile for NET clients, with revocable device tokens. Builds on SHIP-9. | A phone's access can be removed from Settings |
| USR-5 | P3 | S | **Activity.** What was played, by which profile, when. | — |

---

## 9. NET — server mode and other screens

The half of Jellyfin and Plex that rpimc does not have. `Library` already
reads through a `Vfs`, and the scraper is a library crate, which is most of
what a headless server needs.

| Id | Pri | Size | Item | Done when |
|---|---|---|---|---|
| NET-1 | P1 | M | **Headless mode.** `display.mode = "none"` exists for development. Make it a supported way to run: no player, no cage, a systemd unit and a Docker image for amd64 and arm64. | `docker run` with a media volume serves the library API |
| NET-2 | P1 | M | **File streaming.** Authenticated range requests for a file; per-session tokens; play state reported by the client. | `curl -r` returns a byte range; progress from a client appears as a resume point on the TV |
| NET-3 | P1 | L | **Browser player.** Direct play when the browser decodes the file; otherwise remux to fragmented MP4 over HLS with `ffmpeg -c copy`; audio transcoded to AAC when needed (TrueHD, DTS). Subtitles as WebVTT; image subtitles need NET-4. | An HEVC film with DTS audio plays in Safari on a phone from a Pi with the video untouched |
| NET-4 | P2 | L | **Video transcoding.** A bitrate ladder with hardware encoders detected on the host (VAAPI, QSV, NVENC); software only as a last resort with a concurrency limit; subtitle burn-in; sessions cleaned up on stop. On a Pi the UI says why a file cannot be converted. | A 4K film plays at 1080p on a phone from a server with a GPU; a Pi refuses with an explanation |
| NET-5 | P1 | L | **Pointer and touch layout.** The same SolidJS screens with a responsive layout for phones and desktops: touch scrolling, tap targets, no D-pad focus rings. | The library is usable on a 390 px wide phone |
| NET-6 | P1 | M | **Play on the TV from a phone.** A client picks a title and sends it to the Pi; the phone becomes the remote (APP-12). | "Play on TV" starts playback on the Pi from a phone |
| NET-7 | P1 | S | **Versioned API.** `/api/v1`, an OpenAPI document generated from the same Rust types as the `ts-rs` bindings, and a compatibility rule. mpimc and third parties need it. | The spec is published with each release |
| NET-8 | P1 | S | **Remote access guide.** Tailscale, WireGuard or a reverse proxy with TLS. No relay service. | A documented path to watching away from home |
| NET-9 | P2 | XL | **Spike: Jellyfin-compatible API subset.** Enough of Jellyfin's API for existing apps (Findroid, Swiftfin, Infuse) to browse and direct-play. It would replace writing TV and phone apps. Time-box the spike to a week and decide. | A written go or no-go with one client browsing and playing |
| NET-10 | P2 | M | **DLNA server.** Cheaper than NET-9 and reaches smart TVs, with a much poorer interface. | A TV's built-in media app lists and plays films |
| NET-11 | P2 | M | **mpimc sync.** Play state shared between the Pi and the phone app; define which side wins. | An episode finished on the phone is watched on the TV |
| NET-12 | P3 | L | **Downloads for offline.** With mpimc or the browser client. | — |
| NET-13 | P3 | L | **Watch together.** Synchronised playback between clients. | — |
| NET-14 | P3 | L | **Casting.** Chromecast needs a registered receiver app; AirPlay video is not openly implementable. Likely out. | — |

---

## 10. GAME — emulation

Systems: NES, SNES, Game Boy / Color, Game Boy Advance, Nintendo DS,
Nintendo 64, PlayStation. The design handoff (`design/atrium-handoff.md`,
screen 4) already specifies the Games screen: a 3:4 box-art grid, system
filter chips, and a 560 px panel with a screenshot, play stats and
save-state slots.

### Proposed cores

To be confirmed on the Pi by GAME-1 and GAME-14. The table lives in a data
file (GAME-3), so changing a core or adding a system is one row.

| System | Folder | Files | Core (first choice / alternative) | BIOS | Notes |
|---|---|---|---|---|---|
| NES | `nes` | `.nes` `.fds` `.zip` | Mesen / FCEUmm | `disksys.rom` for FDS only | |
| SNES | `snes` | `.sfc` `.smc` `.zip` | Snes9x / bsnes if it holds 60 fps | none | Snes9x's licence forbids commercial use: never bundle it |
| Game Boy, Color | `gb`, `gbc` | `.gb` `.gbc` `.zip` | Gambatte / SameBoy | optional | |
| GBA | `gba` | `.gba` `.zip` | mGBA | optional | |
| DS | `nds` | `.nds` | melonDS DS / DeSmuME | optional (bundled open replacements) | Two screens on 16:9; touch from the right stick |
| N64 | `n64` | `.z64` `.n64` `.v64` | Mupen64Plus-Next with GLideN64 | none | Expect most popular titles at full speed and some that are not; publish a list |
| PlayStation | `psx` | `.chd` `.cue` `.pbp` `.m3u` | PCSX-ReARMed / SwanStation | `scph5500/5501/5502` strongly recommended | Multi-disc through `.m3u`; a memory card per game |

Folder names follow EmulationStation, so RetroPie and Batocera collections
work unchanged.

### Stories

| Id | Pri | Size | Item | Done when |
|---|---|---|---|---|
| GAME-1 | P1 | M | **Spike: RetroArch on the Pi under rpimc.** Compare (a) a Wayland window inside cage and (b) the handoff to KMS, as mpv's HDR route does. Measure frame pacing at 60 Hz, input latency, audio through PipeWire, start and exit time, and whether the output should drop to 1080p for N64 and DS. Check Atrium's launcher first if it had one. | A table like the display spike's, and a decision recorded in `plan.md` section 1 |
| GAME-2 | P1 | M | **Install RetroArch and cores.** Find which of the seven cores Trixie's `libretro-*` packages provide for arm64; for the rest, pinned downloads from the libretro buildbot with checksums, or a build script like `mpv-build.sh`. Release artifacts never contain cores. | `install.sh --games` yields seven working cores on a fresh Pi, and a second run changes nothing |
| GAME-3 | P1 | S | **Systems table.** `systems.toml`: id, names, folder aliases, extensions, cores, BIOS files with hashes, default settings. | Adding Mega Drive is a row and a core install, with no Rust change |
| GAME-4 | P1 | L | **Games in the library.** Source kind `games`; `game` and `game_file` tables; `Item::Game`. Name rules for No-Intro, GoodTools and Redump tags (`(USA)`, `(Rev 1)`, `[!]`, `(Disc 2)`, `[T+Eng]`). Regional variants and revisions become versions of one game; discs become one game with an `.m3u` generated when absent. Hacks and translations stay separate titles. | A table-driven test of 100 real ROM names; a 2,000-ROM folder scans in under 10 s without hashing |
| GAME-5 | P1 | M | **Identification by hash.** CRC32 of the ROM with headers handled (iNES, SNES copier headers, N64 byte order), read inside `.zip`; PlayStation by disc serial. Matched against libretro-database DAT files, refreshed like the anime map with the last good copy kept. Cached by size and mtime. File-name match as the fallback. | 95% of a No-Intro-named set and 80% of a badly named set identify; nothing identifies as the wrong game |
| GAME-6 | P1 | M | **Artwork and metadata.** Under the existing job queue: libretro-thumbnails by canonical name (box art, title screen, in-game shot; no key). Optional ScreenScraper with the owner's account for descriptions, genre, year and players. EmulationStation `gamelist.xml` and media folders import as local data and win, as NFOs do. | A matched library shows box art for over 90% of titles with no key configured |
| GAME-7 | P1 | L | **Launcher.** A session type beside mpv's: generates RetroArch config overrides (video and audio drivers, save and state directories under the data directory, hotkeys, menu off by default), starts the core with the ROM using the route GAME-1 chose, records play time, and reports crashes on screen. Controlled through RetroArch's network command interface: pause, save state, load state, screenshot, quit. | Each system starts from the API and returns to the UI on exit, with focus restored, 20 times in a row |
| GAME-8 | P1 | M | **Saves and save states.** In-game saves (SRAM, memory cards) are the durable record: kept per game, backed up before each launch, included in R5.3. States: automatic state on exit, "Resume" as the primary action, numbered slots with time and RetroArch's own thumbnail. A state made by a different core version is marked and never auto-loaded. | Exit mid-level, reboot, Resume returns to the same frame; a core update does not lose a save file |
| GAME-9 | P1 | M | **Controllers.** RetroArch's autoconfig profiles for common pads; APP-4 for pairing; one exit gesture that works everywhere (Home button, or Select+Start held); player order shown at launch; no key reaches both the game and the backend. | DualSense, Xbox, Switch Pro and 8BitDo pads work in all seven systems with no manual mapping |
| GAME-10 | P1 | L | **Games screen.** Screen 4 of the handoff: grid, system chips, the detail panel bound to focus with a debounce, save-state row, recently played sort. Games rail item, Home's "Pick up a game" row, games in Search. | Matches the handoff at 1080p; the grid benchmark still passes with 2,000 games |
| GAME-11 | P1 | S | **BIOS check.** A `bios` folder; each system's page shows required and optional files as present, missing or wrong (by hash). Nothing is downloaded. | A PlayStation game without a BIOS explains what is missing before it launches |
| GAME-12 | P1 | M | **In-game menu.** One overlay from the exit gesture: resume, save state, load state, reset, change disc, quit. Either RetroArch's menu reduced to these, or rpimc's own drawn through the command interface; choose in GAME-1. | A disc change in a two-disc PlayStation game works from the couch |
| GAME-13 | P1 | M | **Per-system and per-game settings.** Core choice, aspect and integer scaling, a small set of shaders that hold 60 fps on the Pi (CRT, LCD grid), DS screen layout, N64 and PlayStation internal resolution. Defaults per system in GAME-3. The handoff reserves Y for shader options. | A setting changed for one game does not affect another |
| GAME-14 | P1 | M | **Performance list.** A fixed set per system, measured on the Pi 5 with frame-time logging; homebrew and test ROMs for anything automated or committed. Budgets: NES, SNES, GB, GBA and PlayStation at full speed; DS and N64 as a published list of what runs. | The list is in the docs and re-run before each release |
| GAME-15 | P1 | S | **Legal wording.** The README and Games setup page say the project ships no games, BIOS files or cores, and links to none. System badges are text, as in the handoff; no console logos. Fixtures contain homebrew only. | Reviewed once before 0.4 |
| GAME-16 | P2 | M | **RetroAchievements.** Optional login; achievements shown in the panel. | — |
| GAME-17 | P2 | S | **Rewind and fast-forward** on hotkeys where the Pi has headroom (not N64 or DS). | — |
| GAME-18 | P2 | M | **Save sync.** Save files copied to a share or to another rpimc. | — |
| GAME-19 | P3 | M | **More systems.** Mega Drive, Master System, PC Engine and arcade are rows in GAME-3 plus testing. The handoff's mock-up already shows Mega Drive. | — |
| GAME-20 | P3 | L | **Netplay, cheats, PSP, Dreamcast, GameCube.** The last three need standalone emulators or more GPU than a Pi 5 has. | — |

Risks: N64 and DS speed on the V3D GPU; RetroArch's Wayland backend under
cage; a second process that wants the display, alongside mpv's handoff;
core licences (several are non-commercial); and save-state compatibility
across core updates, which is why GAME-8 treats in-game saves as the record.

---

## 11. MORE — other media

All after 1.0 unless priorities change. Each is its own epic.

| Id | Pri | Size | Item |
|---|---|---|---|
| MORE-1 | P2 | XL | **Music.** Tags read from files, MusicBrainz and cover art, artists/albums/tracks screens, gapless playback through mpv, a now-playing screen, playlists, playback that continues while browsing. |
| MORE-2 | P2 | L | **Photos.** Folders and dates, EXIF, a slideshow, thumbnails generated at idle. |
| MORE-3 | P3 | XL | **Live TV and recording.** HDHomeRun and M3U/XMLTV sources, a guide, deinterlacing on the Pi, scheduled recordings to a writable share. |
| MORE-4 | P3 | L | **Audiobooks and podcasts.** |
| MORE-5 | P3 | XL | **Plug-ins.** Themes (APP-10) and providers behind a trait (LIB-10) are the extension points until there is demand for more. |

---

## 12. Parity checklist

| Jellyfin / Plex feature | rpimc today | Backlog |
|---|---|---|
| Movies, shows, anime with metadata | Yes | S2.3–S2.6 leftovers |
| Local NFO and artwork | Yes | LIB-12 for export |
| Fix a wrong match | Yes | — |
| Multiple versions of a film | Yes | — |
| Resume, watched, next up | Yes | PLAY-3 |
| HDR10 output | Yes (handoff) | P3.7, PLAY-8, PLAY-10 |
| Audio and subtitle selection | mpv keys only | P3.3, PLAY-1, PLAY-2, PLAY-5 |
| Audio passthrough | No | P3.8 |
| Refresh-rate matching | HDR only | P3.4 |
| Home, Search, Settings | No | U4.6–U4.8 |
| Collections, playlists, favourites | No | LIB-1, LIB-2 |
| Skip intro | No | PLAY-4, PLAY-6 |
| Seek previews | No | PLAY-7 |
| Subtitle download | No | LIB-5 |
| Metadata editing | Match only | LIB-4 |
| Users and parental controls | No | USR-1 to USR-3 |
| Trakt and similar | No | LIB-8, LIB-9 |
| Streaming to other devices | No | NET-1 to NET-6 |
| Transcoding | No | NET-3 (audio, remux), NET-4 (video, not on a Pi) |
| Apps for phones and TVs | mpimc, separate | NET-5, NET-9, NET-11 |
| Remote access | No | NET-8 |
| DLNA | No | NET-10 |
| Music, photos | No | MORE-1, MORE-2 |
| Live TV and DVR | No | MORE-3 |
| Watch together, downloads | No | NET-12, NET-13 |
| Plug-ins | No | MORE-5 |
| Games | No (designed) | GAME-1 to GAME-15 |

---

## 13. Suggested first ten

1. D1 and SHIP-1: licence.
2. SHIP-3 and SHIP-4: personal references out, layout tidy. **Done.**
3. SHIP-5: CI green on GitHub.
4. S2.3: record fixtures and run the corpus test with a TMDB key.
5. SHIP-9: close the open API.
6. SHIP-6 to SHIP-8: releases, install from a release, prebuilt HDR player.
7. SHIP-2, SHIP-10, SHIP-11: README, config reference, community files.
8. Tag 0.1 and ask two people with a Pi 5 to install from the README.
9. GAME-1: the RetroArch spike, alongside the start of M4.
10. USR-1: profiles in the schema, before more tables depend on play state.
