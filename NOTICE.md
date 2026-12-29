# Third-party notices

rpimc is under the [MIT License](LICENSE), except for the parts below.

| What | Where | Licence |
|---|---|---|
| Archivo typeface, © 2020 The Archivo Project Authors | `web/public/fonts/` | [SIL Open Font License 1.1](web/public/fonts/OFL.txt) |
| `overlay-hdr.patch`, a change to mpv | `packaging/pi/mpv/` | LGPL-2.1-or-later, as the mpv files it changes |

**Release downloads** also contain:

- **mpv**, built from its published source with `overlay-hdr.patch`, as a
  separate program in `mpv/`. The build is under the GPL, version 2 or later.
  Each release carries the exact source as `mpv-source.tar.gz`; the build
  script and patch are in `packaging/pi/`.
- **Rust and JavaScript libraries** compiled into rpimc. Their notices are in
  `THIRD-PARTY-LICENSES.txt`, written by `tools/third-party.py`.

rpimc runs these programs, which the installer gets from Raspberry Pi OS and
does not redistribute: cage, Chromium, mpv, FFmpeg, PipeWire.

## Metadata

This product uses the TMDB API but is not endorsed or certified by TMDB.
Anime data comes from AniList, id mappings from Fribb/anime-lists, and
optional ratings from OMDb. Each owner uses their own keys; no metadata or
artwork is part of this repository.
