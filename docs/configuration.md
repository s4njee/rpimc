# Configuration

rpimc reads two files, both optional:

| File | Holds |
|---|---|
| `~/.config/rpimc/config.toml` | Settings. The installer writes a [starting point](../packaging/pi/config.toml) once, and never changes it after that |
| `~/.config/rpimc/secrets.toml` | [Provider keys](#provider-keys), kept apart so that you can share the other file |

Apply changes with `sudo systemctl restart rpimc`. A misspelt key stops rpimc
with an error that names it: `journalctl -u rpimc -n 20`.

A test checks that every setting is on this page.

## `[server]`

| Key | Default | |
|---|---|---|
| `listen` | `"127.0.0.1:8787"` | Address and port. The default lets in only the Pi itself. `"0.0.0.0:8787"` lets in your network, where each device pairs once with a code shown on the TV |
| `web_dir` | the installed interface | Folder of the built interface, for development |

Paired devices are kept in `~/.local/share/rpimc/devices.json`. To unpair them
all, delete that file and restart rpimc.

## `[display]`

| Key | Default | |
|---|---|---|
| `mode` | `"none"` | `"cage"`: rpimc runs the screen, as on a Pi. `"none"`: open the interface in a browser yourself, as on a desktop |

The `cage` table follows.

## `[display.cage]`

| Key | Default | |
|---|---|---|
| `connector` | `"HDMI-A-1"` | The HDMI port the TV is on. The Pi's second port is `"HDMI-A-2"`; change it in `[player.hdr]` too |
| `output_mode` | `"3840x2160@60"` | Resolution and refresh rate of the interface. For a 1080p TV: `"1920x1080@60"` with `scale = 1` |
| `scale` | `2` | How much the 1080p interface is enlarged. Drawing it at 4K is slower |
| `cage` | `"cage"` | The compositor to run |
| `chromium` | `"chromium"` | The browser to run |
| `seat_backend` | `"seatd"` | How cage gets access to the screen (`LIBSEAT_BACKEND`) |
| `extra_chromium_flags` | `[]` | More arguments for Chromium |

## `[library]`

| Key | Default | |
|---|---|---|
| `rescan_minutes` | `30` | How often every source is scanned again |
| `probe_jobs` | `2` | Files examined at once. More is faster, and less smooth while it runs |
| `db` | `~/.local/share/rpimc/library.db` | The library database: matches, watched marks, resume points |
| `art_cache` | `~/.cache/rpimc/art` | Posters and backdrops. Safe to delete |

The `sources` are a list of tables, below.

## `[[library.sources]]`

One block for each folder. All three keys are required.

| Key | |
|---|---|
| `name` | What to call it |
| `path` | The folder |
| `kind` | `"movies"`, `"shows"` or `"anime"`: everything in the folder is treated as this |

A series can be pinned to its match when its name is not enough: put a
`series.json` in its folder (`{"tmdb_id": 1399}`, `{"anilist_id": 21}`, or
`{"numbering": "absolute"}`), a Kodi `tvshow.nfo`, or a tag in the folder's name
such as `{tmdb-1399}` or `[anilistid-21]`.

## `[shares]`

Network shares found by themselves. A share counts if it is called movies,
films, tv, shows, series or anime.

| Key | Default | |
|---|---|---|
| `discover` | `false` (`true` on an installed Pi) | Find NFS and guest SMB shares, and mount them read-only under `/media/rpimc` |
| `every_minutes` | `5` | How often to look |
| `helper` | `"/usr/local/libexec/rpimc-mount"` | The program that mounts them, run with `sudo` |

An SMB share that needs a password has to be mounted by you (for example in
`/etc/fstab`) and added under `[[library.sources]]`.

## `[scrape]`

| Key | Default | |
|---|---|---|
| `language` | `"en-US"` | Language of titles and descriptions |
| `region` | `"US"` | Country whose age ratings are shown |
| `anime_titles` | by language | `"english"`, `"romaji"` or `"native"`. Unset: English if `language` is English, else romaji. Changing it renames every anime |

## `[player]`

| Key | Default | |
|---|---|---|
| `mpv` | `"mpv"` | Player for SDR |
| `ffprobe` | `"ffprobe"` | Reads each file's format |
| `sdr_args` | chosen by `display.mode` | Replaces mpv's arguments for SDR |
| `wayland_display` | `"wayland-0"` | The Wayland socket cage opens |

The `hdr` table follows. Without it, HDR films play as SDR and look washed out.

## `[player.hdr]`

How HDR films play: the interface closes, this player takes over the screen,
and the interface returns afterwards.

| Key | Default | |
|---|---|---|
| `mpv` | required | The HDR player, `"/opt/rpimc-mpv/bin/mpv"` once installed |
| `args` | required | Its arguments. `{mode}` becomes the film's resolution and frame rate |
| `connector` | `"HDMI-A-1"` | The HDMI port whose colour depth is raised. Change `--drm-connector` in `args` as well |
| `max_bpc` | `12` | Colour depth to ask for, in bits. `0` leaves it alone. Try `10` or `8` if the TV shows no picture |
| `pre` | `[]` | Commands to run just before the player, each a list: `[["cmd", "arg"]]` |

## Provider keys

`~/.config/rpimc/secrets.toml`. Keep it private: `chmod 600` it.

```toml
tmdb = "..."
omdb = "..."
```

| Key | |
|---|---|
| `tmdb` | Films and TV shows: names, descriptions, artwork. Free for personal use: make an account at [themoviedb.org](https://www.themoviedb.org), open Settings, then API, and ask for a key. Either the "API Key" or the "API Read Access Token" works |
| `omdb` | Optional. IMDb, Rotten Tomatoes and Metacritic ratings. Request a free key at [omdbapi.com](https://www.omdbapi.com/apikey.aspx) |

Anime needs no key. Without a TMDB key, films keep the names of their files and
show the artwork beside them.
