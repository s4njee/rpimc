# rpimc spike: can a webview drive a Pi 5 media center?

Throwaway code that answers one question before rpimc is designed: can the
whole 10-foot interface be HTML/CSS in a webview (so it can be restyled freely)
while video still plays smoothly on a Raspberry Pi 5?

**Answer, measured on *neo* (the development Pi) on 2026-11-03: yes, with Chromium under
cage (setup B), not with WPE.** SDR video plays inside cage. HDR plays
through a handoff to Atrium's patched mpv, at 12-bit BT.2020 with the
content's own refresh rate. Details are under [Findings](#findings).

## Layout

```
backend/server.py     stdlib-only Python: serves the UI and library, launches the
                      webview, runs players, records results/*.jsonl
players.json          player profiles (mpv variants, Kodi), with handoff on or off
web/                  the UI: Atrium Movies grid, two CSS themes, D-pad spatial nav,
                      gamepad, frame-time benchmark; video-test.html for <video>
scripts/
  make-fixtures.sh    desktop: encode the test clips and posters into fixtures/
  install-pi.sh       Pi: apt packages, seatd, PipeWire linger; --cma raises CMA
  deploy.sh           push spike/ to the Pi, pull results back, run commands there
  run-hybrid.sh       setup B with HDR handoff: backend outside cage, cage + Chromium
                      as the UI, SDR inside cage, HDR stops cage (recommended)
  run-wayland.sh      setup B with the backend inside cage (SDR only)
  set-max-bpc.sh      raise the HDMI connector's max bpc (root, display free)
  run-drm.sh          setup A: Cog on bare KMS, players take the display over
  run-dev.sh          desktop: browser at http://localhost:8787
  chromium-cmd        builds the Chromium kiosk command (output mode, scale)
results/              benchmark and playback logs (results/<host>/ = Pi runs; not in git)
```

Two things the spike used now live only in the project itself:

- **Fonts:** copy `web/public/fonts/` to `docs/spike/web/fonts/` for the
  original look; without them the page falls back to the system font.
- **The patched mpv:** build it with
  `RPIMC_MPV_PREFIX=/opt/mpv-dev packaging/pi/mpv-build.sh`.

## The two setups

| | A. WPE on bare KMS (`run-drm.sh`) | B. Wayland kiosk (`run-wayland.sh`) |
|---|---|---|
| Display owner | Cog (`--platform=drm`) | cage |
| Webview | WPE WebKit 2.48 | Chromium 156 (or Cog `--platform=wl`) |
| Playback | handoff: stop Cog, run mpv/Kodi on KMS, restart Cog, restore focus | mpv is a second Wayland window above the UI; frames go to the compositor as dmabufs |

## Running it

Run from `docs/spike/`. `PI` is your Pi's address, e.g. `export PI=raspberrypi.local`.

On the desktop, once:

```bash
scripts/make-fixtures.sh
```

```bash
scripts/deploy.sh push
```

On the Pi, once:

```bash
ssh $PI 'cd rpimc-spike && ./scripts/install-pi.sh'
```

Setup B, the recommended one. The TV is set to 4K, the UI renders at 1080p and is upscaled, and video plays at native 4K:

```bash
ssh $PI 'cd rpimc-spike && scripts/run-wayland.sh'
```

Keys: arrows move, Enter plays, Esc/Backspace stops playback, P cycles the
player profile, T switches theme, F shows the FPS meter, G runs the
benchmark. A gamepad works too (D-pad, A, B).

Benchmark on load, labelled, then fetch the results:

```bash
ssh $PI 'cd rpimc-spike && QUERY="?bench&seconds=10&label=try1" scripts/run-wayland.sh'
```

```bash
scripts/deploy.sh pull
```

Benchmark query switches: `mode=nav|h|v|idle` (zig-zag, along rows only,
down columns only, no input), `seconds`, `step` (ms between moves), `cards=N`,
`noimg`, `flat`, `layers`, `native` (see `web/styles.css`).

Trigger playback without a remote (ids: 0 = 1080p60 H.264, 1 = 1080p60 HEVC,
2 = 4K23.976 HDR10, 3 = 4K25 HDR10, 4 = 4K30 HEVC 10-bit, 5 = 4K60 HEVC 8-bit):

```bash
ssh $PI 'curl -s -XPOST localhost:8787/api/play -d "{\"id\":5,\"profile\":\"mpv-dmabuf-wayland\"}"'
```

HDR through the handoff (build the patched mpv first, as above):

```bash
ssh $PI 'cd rpimc-spike && PROFILE=mpv-hdr-plane scripts/run-hybrid.sh'
```

Each playback appends to `results/playback.jsonl`: time to first frame,
hwdec, drops in a steady window after 5 s warm-up, and **speed** (video
seconds per wall second). Atrium learned that a low drop count can hide slow
motion, so speed is the number to trust.

## Findings

All runs on neo: Pi 5 4 GB, Trixie, kernel 6.18.50, Mesa 26.2.2, Samsung 4K
TV on HDMI-A-1. Poster grid of 300 cards; benchmark moves focus every 120 ms.
The raw result lines were not committed.

### UI frame rate

| Webview | Output | Rendered at | Benchmark | fps | p99 ms |
|---|---|---|---|---|---|
| WPE (Cog DRM) | 4K | 4K | navigate | 3.9 | 340 |
| WPE (Cog DRM) | 1080p | 1080p | navigate | 9.5–16.6 | 170–195 |
| WPE (Cog DRM) | 1080p | 1080p | idle | 62.3 | 17 |
| WPE (Cog DRM) | 1080p | 1080p | navigate, no poster images | 61–62 | 22–30 |
| WPE (Cog DRM) | 1080p | 1080p | navigate, poster per layer | 28.1 | 89 |
| **Chromium (cage)** | 1080p | 1080p | navigate / scroll / focus | **59.6–60** | **17.4** |
| **Chromium (cage)** | 4K, scale 2 | 1080p, upscaled | navigate | **56.5** | 34 |
| Chromium (cage), CMA 512 MB | 4K, scale 2 | 1080p, upscaled | navigate, 3 launches after reboot | 50.9, 53.8, 55.1 | 34 |
| Chromium (cage) | 4K | 4K | navigate | 43.2 | 50 |

WPE presents frames fine (62 fps idle) but repaints the poster images on
every focus move: about 80 ms per horizontal move and about 165 ms per frame
while scrolling. Neither display-sized posters, square corners, native
scrolling nor per-poster layers fixed it, and forcing CPU rendering made it
worse. Chromium needed no tuning.

### Playback

| Setup | Player | Clip | Dropped (steady window) | Speed | First frame |
|---|---|---|---|---|---|
| B, 1080p output | mpv `dmabuf-wayland`, `hwdec=drm` | 4K30 HEVC 10-bit | 0 / 721 | 1.001 | 381 ms |
| B, 1080p output | same | 4K60 HEVC 8-bit | 0 / 1442 | 1.000 | 360 ms |
| B, 4K output | same | 4K60 HEVC 8-bit | 0 / 1441 (5 at start) | 1.000 | 564 ms |
| B, 4K output | same | 4K30 HEVC 10-bit | 0 / 720 | 0.999 | 528 ms |
| B, 4K output, CMA 512 MB, 2 sessions | same | 4K60 HEVC 8-bit | 0 / 1442, 0 / 1441 (0 at start) | 1.000 | 680–800 ms |
| B, 4K output, CMA 512 MB, 2 sessions | same | 4K30 HEVC 10-bit | 0 / 721, 0 / 721 | 1.000 | 615–630 ms |
| A, 1080p | mpv `vo=drm`, `drm-copy` (handoff) | 1080p60 HEVC | 1034 / 1453 (71%) | 0.999 | 684 ms |

In setup A the handoff mechanics work: Cog is down 164 ms after Play, and
after playback the UI is back in 685 ms with focus restored. But `vo=drm`
drops frames even at 1080p, as Atrium found.

Stock mpv on bare KMS dropped 38–83% at 4K in Atrium. Atrium's working
4K path is its patched mpv on a KMS plane (below), which needs the whole
display to itself. `dmabuf-wayland` is the first path with no drops and
real-time speed that runs *inside* the compositor, so SDR playback needs
no handoff.

### HDR: Atrium's working configuration

From Atrium's `packaging/pi/VERIFIED.md` (2026-09-13, seen working on two
Pis): 4K25 HDR10 at 12-bit BT.2020, 1.00× speed, zero
drops.

- mpv 0.40.0 plus `atrium/packaging/pi/mpv/overlay-hdr.patch`, built into
  `/opt/mpv-dev` by `atrium/packaging/pi/mpv-build.sh`. Without the patch,
  overlay mode never fills `target_params`, so mpv sends no HDR metadata.
- `--vo=gpu --gpu-context=drm --hwdec=drm --gpu-hwdec-interop=drmprime-overlay
  --drm-drmprime-video-plane=primary --drm-draw-plane=overlay`. With the
  planes the other way round, vc4 rejects every commit.
- `--drm-mode=WxH@R` matched to the content's rate and read at Play: mode
  indices change when the TV is re-probed.
- Whoever owns KMS before mpv must request the connector's maximum `max bpc`;
  mpv never sets it, and after a reboot it is 8.

### HDR in rpimc: measured

**Inside cage: not possible with stock cage.** cage 0.3.1 (wlroots 0.20)
does not offer `wp_color_manager_v1`, the only way a Wayland client can ask
the compositor for HDR output. wlroots has the support, so a cage patch could
add it; that is a project of its own.

**Through a handoff: works.** `run-hybrid.sh` runs the backend outside cage.
For an HDR profile it stops cage and Chromium, raises `max bpc`, runs the
patched mpv with `--drm-mode` set to the clip's own rate (`{mode}`, from
ffprobe), then restarts cage. Kernel state captured mid-playback
(`/sys/kernel/debug/dri/1/state`):

| Clip | CRTC mode | Video plane | Connector | Dropped | Speed | Play → frame | End → UI back |
|---|---|---|---|---|---|---|---|
| 4K25 HDR10 | 3840×2160 @ 25 | P030 | BT2020_RGB, bpc 12 | 0 / 599 | 0.999 | 1.0 s | 1.25 s |
| 4K23.976 HDR10 | 3840×2160 @ 23.976 | P030 | BT2020_RGB, bpc 12 | 0 / 576 | 1.000 | 1.0 s | 1.21 s |
| 4K60 SDR, inside cage, same session | (cage's 4K60) | — | — | 0 / 1441 | 1.000 | 0.7 s | — |

The HDR clips are test patterns tagged PQ/BT.2020 with mastering metadata
(`make-fixtures.sh`), so this proves the signal path, not picture quality.

What the handoff costs and needs:

- **About 1.2 s of black before and after an HDR film**, mostly
  restarting cage and Chromium (the page itself loads in about 0.45 s). The
  backend restores focus from its saved state.
- **`max bpc` needs root while nobody is master.** Even root is refused while
  cage runs, and mpv never sets it. The spike calls `sudo -n
  scripts/set-max-bpc.sh` (modetest). rpimc needs a small privileged helper
  or capability for this.
- **The backend must live outside cage** so it can stop and restart it;
  inside-cage SDR players then need `WAYLAND_DISPLAY=wayland-0` (profile
  `env`). Never export `WAYLAND_DISPLAY` to cage itself, or it starts nested.
- Stopping cage takes stopping its child: SIGTERM to cage alone leaves it
  waiting on the client it launched.

### Caveats

- **Not watched yet.** mpv cannot see frames the compositor drops after it
  hands them over. Speed 1.000 rules out slow motion, but someone should
  watch the 4K60 clip on the TV and confirm it looks smooth.
- **CMA must be raised for a 4K compositor.** The stock pool is 64 MB and
  the console keeps a 16.6 MB 4K framebuffer. After a session of 4K runs,
  cage failed to start ("Swapchain for output 'HDMI-A-1' failed test") with
  0 kB CMA free. `scripts/install-pi.sh --cma` sets `cma-512` (needs a
  reboot). It is applied on neo, with the original saved as
  `/boot/firmware/config.txt.rpimc-backup`. Since then cage starts cleanly,
  and CMA free returned to 513,792 kB after each of three sessions (no leak).
- Test clips are synthetic (testsrc2 plus noise, 10–50 Mbit/s). Real
  remuxes, HDR (see above) and audio passthrough are untested here.
- Rate matching is proven on the HDR handoff path (23.976 and 25). For SDR
  inside cage every run used a 60 Hz output with 30 and 60 fps clips; 24p
  and 25p SDR films need cage's output switched (for example `wlr-randr`)
  or they will judder. That is untested.
- The HDR picture has not been confirmed by eye on the TV in this spike
  (Atrium's run with the same build was).
- The `kodi-gbm` profile and `video-test.html` (the webview's own `<video>`)
  have not been run.
- 4 GB Pi; Chromium plus mpv used well under 2 GB, but long sessions were
  not soak-tested.
