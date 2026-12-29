# rpimc

[![ci](https://github.com/s4njee/rpimc/actions/workflows/ci.yml/badge.svg)](https://github.com/s4njee/rpimc/actions/workflows/ci.yml)

A media center for the Raspberry Pi 5. Plug the Pi into a TV and it starts
straight into your movies, TV shows and anime, from local folders or shares on
your network, and plays 4K HDR films with the TV switched to HDR.

![The Movies screen: a grid of posters with one highlighted](docs/images/movies.webp)

![A show's page: its seasons, and the first episodes with a Play button](docs/images/show.webp)

*Screenshots use the generated demo library.*

> **Status: preview.** The library and playback work; there are no Home,
> Search or Settings screens yet, and setup means editing a text file.
> The [backlog](docs/backlog.md) has the plan.

## What it does

- **Finds your media.** Scans folders, and finds NFS and guest SMB shares on
  the network by itself. Shares are mounted read-only.
- **Identifies it.** Films and shows on TMDB, anime on AniList, ratings from
  OMDb. A wrong match can be fixed from the sofa.
- **Respects your files.** Artwork beside the files, and `series.json` or Kodi
  `tvshow.nfo` files, win over anything downloaded.
- **Plays HDR10 as HDR.** 12-bit, at the film's own resolution and frame rate.
- **Remembers.** Resume points, watched marks, next episode.

## What it does not do yet

| | |
|---|---|
| Choosing audio and subtitles on screen | Only the keys <kbd>A</kbd> and <kbd>S</kbd> |
| Matching the TV's frame rate for SDR films | They play at 60 Hz |
| Dolby Vision | Profile 5 is refused; others are untested |
| Surround sound passthrough | Untested |
| SMB shares with a password | Guest shares only |
| Film `.nfo` files without a TMDB key | They are read only when a key is set |
| Music, photos, live TV, games, user profiles | Planned |
| Streaming to phones and other TVs | Planned. The Pi 5 has no video encoder, so it will not convert video for them |

## What you need

- **Raspberry Pi 5.** Developed on the 4 GB model. Other Pis are untested.
- **Raspberry Pi OS Lite (64-bit), Trixie.** The installer refuses others: only
  Raspberry Pi's own FFmpeg can use the Pi's video decoder.
- **A keyboard, or a remote that acts as one.** A TV's own remote does not work
  yet.
- For HDR, a 4K HDR TV and a cable rated for it.

The Pi 5 decodes HEVC (H.265) in hardware, up to 4K at 60 frames a second.
H.264, VP9 and AV1 are decoded in software: expect 1080p to be fine and 4K to
struggle.

## Install

> No release is published yet. Until there is one, install from a checkout:
> see [CONTRIBUTING.md](CONTRIBUTING.md#on-a-pi).

On the Pi, as your normal user:

```sh
curl -fsSLO https://github.com/s4njee/rpimc/releases/latest/download/install.sh
bash install.sh --dry-run    # shows what it would change
bash install.sh
sudo reboot
```

The Pi then starts into rpimc. Run `install.sh` again to update, or with
`--uninstall` to remove it; your media is never touched.

**Add your media.** Shares named `movies`, `tv` or `anime` on your network
appear by themselves. For folders, edit `~/.config/rpimc/config.toml`:

```toml
[[library.sources]]
name = "Films"
path = "/mnt/media/Movies"
kind = "movies"          # or "shows" or "anime"
```

**Add a TMDB key** so that films and shows get posters and descriptions. It is
free: [how to get one](docs/configuration.md#provider-keys).

Then `sudo systemctl restart rpimc`. Every setting is in
[docs/configuration.md](docs/configuration.md).

## Keys

| | Browsing | Playing |
|---|---|---|
| Arrows | Move | Left/right: back 10 s, on 30 s. Up/down: 5 min |
| Enter | Open or play | Pause |
| Esc, Backspace | Back | Stop |
| <kbd>A</kbd> | Play | Next audio track |
| <kbd>S</kbd> | | Next subtitles |
| <kbd>W</kbd> | Mark watched | |
| <kbd>R</kbd> | Rescan | |

## From a phone or another computer

By default only the TV itself can use rpimc. To let other devices on your
network in, set `listen = "0.0.0.0:8787"` under `[server]` and open
`http://<the Pi's address>:8787`. The TV shows a code; type it in once per
device. The connection is not encrypted, so do not expose it to the internet.

## Contributing

Reports from different TVs and cables are especially useful. See
[CONTRIBUTING.md](CONTRIBUTING.md); [docs/plan.md](docs/plan.md) explains the
design and what was measured.

## Licence and credits

rpimc is under the [MIT License](LICENSE); [NOTICE.md](NOTICE.md) lists the
parts that are not. It stands on mpv, FFmpeg, cage and Chromium.

This product uses the TMDB API but is not endorsed or certified by TMDB.
Anime data comes from AniList and ratings from OMDb.
