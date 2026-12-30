# rpimc v1 release backlog

**Ship when a new owner can install rpimc on a Pi 5, put the laptop away, find a film, watch it, and pick up where they left off tomorrow.** A missing share, bad provider key or failed video must leave them with a usable TV menu and a way to recover.

This checklist covers the [v1 scope and budgets](plan.md) and the [TV interaction design](design/atrium-handoff.md). It includes work already present in the working tree. An open verification item means the release build still needs evidence.

**Release rule.** Close every P0 and pass the Pi checks below on the same candidate. Finish P1 before tagging or record the limitation and workaround in the release notes. A broken core flow, exposed credentials or lost watch history always blocks release.

**Start here.** Run the clean install first. Then walk from empty Home to first playback with the remote. Start recording the TMDB fixtures as soon as a key is available. Run the overnight soak last.

## P0 · Release blockers

### Install and recover

- [ ] **01 · Make a clean install repeatable.**
  - [x] Publish the [Pi 5 quick start](README.md) with prerequisites, SSH, deployment, CMA reboot, HDMI selection, service logs and the difference between dry-run and install-check.
  - [x] Cross-build both ARM64 binaries and build the production UI. Run `python3 tools/test-deploy.py` to verify first deployment, repeat deployment, install-check and Rust-only updates in a disposable home with simulated SSH and system services.
  - [ ] On a fresh Trixie Lite 64-bit card, follow only the guide. Confirm the menu works before login, then run a second `--install`. Record boot time, installer output, config and key checksum results, and the source and resume position before and after. The simulated deploy does not exercise Pi hardware, package installation or SQLite migrations.

- [ ] **02 · Recover from startup failures.**
  - [x] [Startup](crates/rpimc/src/main.rs) checks the web page over loopback before launching cage. An unavailable LAN address retries in the background. The [supervisor](crates/display/src/supervisor.rs) restarts an exited kiosk or one that fails to report ready within 15 seconds.
  - [x] Run `cargo test -p rpimc --test startup` for delayed UI availability, unavailable LAN, browser exit and redacted config errors. With a simulated compositor and headless Chromium, verify Home → Movies after a stalled launch and again after a browser exit.
  - [ ] On the Pi with the updated unit, cold boot without networking and verify local navigation. Restart Chromium and verify the menu responds again without intervention. Check the journal for `kiosk UI ready` after each launch. See [startup recovery](README.md#recover-a-missing-menu).

- [ ] **03 · Rehearse upgrade and rollback.**
  - [x] Every deploy saves the installed version with its settings and library, and `~/rpimc/versions.sh restore` goes back to it. `python3 tools/test-versions.py` covers export while running, refused import, a damaged archive, keys left out, rollback with the same and with a newer schema, and undoing a rollback.
  - [ ] On the Pi, with a populated library: use [backup export and import](crates/rpimc/src/backup.rs) on a populated older database. Export while running, upgrade, then stop the service and restore the prior build and archive together. Verify sources, manual matches, preferences, watched flags and resume times. Check that keys stay out of the archive, missing artwork recovers, and a corrupt archive or import while running leaves the live library intact.

### Reach the first film from the sofa

- [x] **04 · Give empty screens a next action.** Home, Movies, Shows and Anime open Sources with the media kind selected. The on-screen keyboard accepts folder paths with directional keys and OK. Source status distinguishes waiting, scanning, no playable files and unreachable folders. A library with zero filter results offers Clear filters. Verified the first-film flow with headless Chromium, the local service and mpv using a generated clip and an empty provider configuration.

- [ ] **05 · Make the remote sufficient.**
  - [x] Show contextual controls, open episode actions with OK, and expose Mark watched and Mark unwatched there. Gate the FPS and benchmark shortcuts behind `?dev`.
  - [x] Route supported Linux CEC remotes and gamepads to the kiosk or to mpv, with held D-pad repeat and single-press OK and Back. Verify keyboard and injected remote navigation in Chromium and verify playback bindings in mpv with a generated clip.
  - [ ] On the Pi, test USB keyboard, HDMI-CEC and gamepad separately in the library, SDR playback and HDR handoff. With each device, hold arrows, hold OK on a dialog, and use Back twice from playback controls. Verify one action per OK or Back press and no movement in the library while mpv owns input.

- [ ] **06 · Keep the viewer’s place.**
  - [x] Restore Home and Search by shelf and item ID. Save search text, grid sort, filters, scroll position, season and selected episode in the kiosk profile. Keep the focus on the current item through metadata refresh and choose a nearby item after removal.
  - [x] Verify in Chromium with duplicate shelf entries, a scrolled grid, a multi-season show, a deleted title and a manual merge. Restart Chromium with the same profile and verify the original place and a single visible focus indicator. Send OK with a detail page loading and verify the hidden page receives no action.
  - [ ] On the Pi, play HDR from a scrolled grid and from a non-default season. Stop playback and verify place and focus after the kiosk returns.

- [ ] **07 · Finish Settings on the TV.**
  - [x] Save keys and preferences, then apply them through **Restart rpimc** while playback is idle. Dismiss the QR code after a phone save and show provider status and queue counts.
  - [x] Verify the phone flow in Chromium, blocked restart during playback, saved audio language and HDR tone mapping on the next play, and a rejected provider queue finishing with a replacement client in fixture tests.
  - [ ] Reboot the Pi and verify the saved audio language and HDR preference on the TV with its actual HDMI setup.

### Protect the library and playback

- [ ] **08 · Limit LAN access to the intended phone flow.**
  - [x] Other devices reach only the phone page, its key submission and the health check, unless `lan_control` is on. Server tests cover library reads, playback, watched edits, scans and events from another device, and a pairing code that works once, expires and locks after five wrong tries.
  - [ ] Key transfer from the phone is still plain HTTP; the README says so. Protect it or turn it off by default. Check logs, diagnostics and fixtures for secrets.
  - Before: the [Pi config](packaging/pi/config.toml) listens on all interfaces. Local checks cover settings and sources, while [library and player routes](crates/server/src/library.rs) and the event stream have wider access. Restrict private APIs and events to the kiosk by default. Verify that the server denies remote library reads, playback, watch edits and scans. A pairing code must work once, expire after five minutes and lock after five failed attempts. Protect key transfer or disable plain HTTP key entry by default. Check logs, diagnostics and fixtures for secrets.

- [ ] **09 · Survive a disappearing share.**
  - [x] Remember expected NFS and SMB mounts. Discard interrupted scans, keep matches and resume points, show **Unreachable**, and keep local titles playable.
  - [x] Verify startup with an empty configured NFS mount directory and a missing discovered SMB share in an ARM64 Debian VM. Cut both protocols during active scans and verify recovery through **Rescan sources** without duplicates or service restart.
  - [x] Cut both protocols during mpv playback in the VM. Verify the kiosk reports the outage, Resume keeps the last playable position, and a local title plays immediately afterward.
  - [ ] Repeat the disconnects on the Pi and TV, including display restoration after interrupted HDR playback.

- [ ] **10 · Always return from playback.**
  - [x] Show playback startup across the kiosk, accept one Play at a time, and keep the failure available when Chromium reconnects. Return to the configured menu mode before accepting another Play.
  - [x] Exercise missing files, repeated OK, failed mpv launch, IPC timeout, player crashes, and service shutdown on both [playback routes](crates/player/src/lib.rs) in an ARM64 Debian VM with virtual DRM and playback fixtures.
  - [ ] Repeat on the Pi and TV with real SDR and HDR output. Verify the HDMI refresh rate and display ownership after failed playback and service shutdown.

- [ ] **11 · Make Resume tell the truth.**
  - [x] A film in parts plays as one file (`--merge-files`), so its position, resume and 90% threshold are the whole film's. The next episode no longer starts at the resume point of the one before it. Resume points and watched marks reach the disk before a save returns.
  - [ ] On the Pi, with parts in SDR and HDR too: play a film and an episode past 30 seconds, stop, reboot and resume. Check Start over, the 90% threshold, credits, manual unwatched and Continue watching. Interrupt a long play and verify progress within one 10-second save interval. The player skips `--start` for stacked files. Resume the correct part and offset or suppress the offer for stacks. Finishing part one alone must never mark the whole film watched.

- [ ] **12 · Make matching accuracy a real test.** The [60-name movie corpus](crates/scrape/tests/corpus.rs) returns success when recordings are absent. Run `tools/record-fixtures` with a local TMDB key, review sanitized recordings and require complete offline replay in CI. Pass at least 57 of 60 under the corpus rules with zero wrong automatic matches. Keep the [20-series anime test](crates/scrape/tests/anime_series.rs) green. On an ambiguous episode, show unavailable details and preserve a manual correction across rescan.

## P1 · Finish the TV experience

- [ ] **13 · Show failures where they happen.** A failed [movie refresh](web/src/movies/MovieDetailPage.tsx) currently falls through to a success toast. Test failed refresh, watched update, detail load and WebSocket reconnect. Retain the last good view, distinguish a deleted title from a temporary outage, and offer Retry. Failed requests never produce success or empty-library messages.

- [ ] **14 · Check readability from the sofa.** Review Home, grids, details, Search, Settings and the playback menu at 1920×1080 on the 4K TV in both themes. Use bright backdrops, broken images, long paths, Japanese titles and a dark custom accent. Keep the title, focused action and ring legible and unclipped. Fall back to text for failed art and offer a visible reset for poor accent choices.

- [ ] **15 · Make Up next predictable.** Show the episode and a way to cancel during the ten-second countdown. Test pause, seek back, cancel, season finale and a missing next file. Compatible HDR episodes use one mpv process. A format change returns cleanly to the library or starts on the correct route. Only completed episodes gain a watched mark.

- [ ] **16 · Make maintenance understandable.** Label discovered, configured and user-added sources. Confirm removal by name and explain that media stays on disk. Re-adding restores progress. Show the build version in About and make Recent errors reachable with the D-pad even when the list is long. Document `rpimc --diagnose` and what to redact before sharing output.

## Release candidate checks

**Automate the main journey.** Run the production web bundle against a temporary library with one movie, a two-episode show and an anime title with aliases. Use directional keys, OK and Back to add a source, find a title by alias, play, stop, resume from Home and return to the original shelf. Simulate a player event and a page reload in CI, then repeat with real mpv and a remote on the Pi.

Record the commit, OS and player versions, TV and audio setup, input devices, samples, actual measurements and pass/fail results with the release. Earlier runs on `neo` are useful baselines. [The benchmark](tools/bench.sh) enforces only grid performance.

| Check | Required evidence |
| --- | --- |
| Clean checkout | [CI](.github/workflows/ci.yml) passes Rust formatting, Clippy, tests, generated API type checks, web tests, production build and `cargo pi`. Include the Lua script, phone assets and offline fixtures. |
| Boot and shutdown | Power-on to a menu that responds to input ≤ 20 s. Stopping `rpimc.service` returns a usable console. |
| Grid and library | `PI=<host> tools/bench.sh` at 4K scale 2 with 1,500 cards achieves ≥ 55 fps and p99 ≤ 34 ms. Scan 1,000 NFS movies without scraping in ≤ 2 min. First full scrape ≤ 10 min. |
| SDR | Play to first frame ≤ 1.0 s. Check 4K60 HEVC, 1080p60 H.264 and 1080p VP9. Verify 23.976, 24, 25 and 50 Hz switching and return to 60 Hz. |
| HDR | First frame and return to usable menu each ≤ 1.5 s. Verify BT2020_RGB, 12-bit output and zero drops at 4K23.976 and 4K25. Check HLG tone mapping, DV5 refusal with explanation and DV8 HDR10 fallback. |
| Sound and subtitles | On both routes verify HDMI PCM stereo and 5.1, language defaults, ASS rendering, subtitle delay and chapter changes. Record AC-3, E-AC-3, DTS and TrueHD separately. Unsupported passthrough falls back to audible PCM. |
| Eight-hour soak | Alternate browsing, scanning, SDR, HDR, idle and network loss. Sample backend and Chromium RSS hourly. Backend stays ≤ 150 MB, neither process shows sustained growth, and no display or input failure requires intervention. |

**After v1.** Keep new media types, profiles, sync services and compositor HDR out of this release. Track them separately from fixes to the existing Movies, Shows and Anime flows.
