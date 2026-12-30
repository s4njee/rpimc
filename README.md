# rpimc

rpimc boots a Raspberry Pi 4 or 5 into a TV interface for movies, shows, anime
and games. It plays local files and network shares with mpv, and starts games
in [retroZ](https://github.com/s4njee/retroZ). You can play a film without
setting up a metadata provider.

## Quick start on a Raspberry Pi

Use a dedicated Pi with **Raspberry Pi OS Lite (64-bit), Trixie**, a TV and
a USB keyboard for setup. A Pi 5 is the tested target; a Pi 4 should work
but has not been tried. Menus run at 4K60; the TV switches to each film's
own size and frame rate while it plays. The following
commands run on your **build computer** from the repository root. Commands
inside `ssh` run on the Pi.

### 1. Prepare the Pi

In Raspberry Pi Imager, choose the Lite image, set a hostname and a regular
user with sudo access, configure networking and enable SSH with your public
key. Use a fresh card or one you can erase. Connect the TV and turn it on
before powering up. Leave the Pi booting to the console without auto-login.

Use a trusted LAN. The [sample configuration](packaging/pi/config.toml)
listens on all interfaces on port 8787 and discovers NFS and SMB shares.
For a local-only setup, set `listen = "127.0.0.1:8787"` under `[server]` and
`discover = false` under `[shares]` after deployment. This disables phone pairing.

Replace the example user and hostname below. An IP address also works if
`.local` resolution fails. Keep the same user for subsequent deploys.

```sh
export PI=media@raspberrypi.local
ssh "$PI" 'uname -m; grep ^VERSION_CODENAME= /etc/os-release; grep -H . /sys/class/drm/card*-HDMI-A-*/status'
ssh -t "$PI" 'sudo apt-get update && sudo apt-get install -y rsync'
```

Look for `aarch64`, `VERSION_CODENAME=trixie` and a `connected` HDMI output.
For example, `card1-HDMI-A-2/status:connected` means `HDMI-A-2`. Note the
connector for step 3. Both machines need internet access for the first build.

### 2. Prepare the build computer

Use macOS or Linux with Bash, Git, OpenSSH, rsync, a C/C++ toolchain, CMake,
Rust via rustup (1.98 or newer), Node.js 24 with npm, and Zig 0.17.1.
The [CI workflow](.github/workflows/ci.yml) uses the same Node and Zig
versions. Install the Rust target and cross-build command once.

```sh
rustup target add aarch64-unknown-linux-gnu
cargo install --locked cargo-zigbuild --version 0.25.1
rustc --version
zig version
node --version
npm --version
```

### 3. Install and select the display

```sh
PI="$PI" tools/deploy.sh --install
```

The script builds both ARM64 binaries, tests and bundles the UI, then copies
them to `~/rpimc` on the Pi. The [installer](packaging/pi/install.sh) uses
sudo to install packages, set up seatd and user lingering, enable the boot
service and install the read-only share mount helper with its sudoers rule.
It builds a separate HDR player in `/opt/rpimc-mpv` and downloads retroZ to
`/opt/retroz`. Allow several minutes.

If the TV is on `HDMI-A-1` (the port beside the USB-C power socket) and
supports 4K60, keep the defaults. Otherwise
edit the **installed** file before rebooting.

```sh
ssh -t "$PI" 'nano ~/.config/rpimc/config.toml'
```

- For `HDMI-A-2`, change all three `HDMI-A-1` occurrences. They select the
  cage output, the HDR colour-depth connector and mpv's `--drm-connector`.
- For a 1080p TV, or on a Pi 4, set `output_mode = "1920x1080@60"` and
  `scale = 1` in `[display.cage]`.
- A Pi 4 plays 4K60 films at 1080p60 unless `hdmi_enable_4kp60=1` is in
  `/boot/firmware/config.txt`, which makes it run hotter.
- For an SDR-only TV, add a `[player]` section immediately before `[player.hdr]` with
  `hdr_enabled = false`.

The installer changes the stock `dtoverlay=vc4-kms-v3d` line to
`dtoverlay=vc4-kms-v3d,cma-512` in `/boot/firmware/config.txt` and saves
the original as `config.txt.rpimc-backup`. If it reports an unexpected
overlay, review the existing line with `sudoedit /boot/firmware/config.txt`
on the Pi and set `cma-512` there, preserving other options. Avoid duplicate
overlays. **Reboot** to apply display memory and group changes.

```sh
ssh -t "$PI" 'sudo reboot'
```

### 4. Verify boot and a second install

Wait for the TV menu **before logging in over SSH**. Use the arrow keys,
Enter and Esc to reach Settings. An empty library is fine. The release
target is a responsive menu within 20 seconds of power-on.

```sh
ssh "$PI" 'systemctl is-enabled rpimc.service && systemctl is-active rpimc.service'
ssh "$PI" 'grep CmaTotal /proc/meminfo; ~/rpimc/bin/rpimc --diagnose'
```

Expect `enabled`, `active` and roughly 512 MiB of CMA. To check persistence,
open **Add a folder** on Home or an empty library screen. In **Settings →
Sources**, choose **Enter folder path** and use the on-screen keyboard to
enter the absolute Pi path. Use the folder name or enter a custom name,
confirm the media kind and choose **Add folder**. When the source shows
**Ready**, open its library. Play a film for a minute, stop and confirm Resume appears.
Change a preference and save it. Provider keys are optional.

If an NFS or SMB source shows **Unreachable**, reconnect the share and choose
**Rescan sources** in Settings. rpimc keeps the existing titles and resume points
while the share is offline. For a share mounted outside discovery, an
`/etc/fstab` entry lets rpimc recognize it before its first successful mount.

```sh
checksums=$(ssh "$PI" '
  cd ~/.config/rpimc || exit 1
  sha256sum config.toml
  if test -f secrets.toml; then sha256sum secrets.toml; fi
')
PI="$PI" tools/deploy.sh --install
printf '%s\n' "$checksums" | ssh "$PI" 'cd ~/.config/rpimc && sha256sum -c -'
unset checksums
```

The installer should report `nothing to change` on an unchanged Pi. Expect
`OK` for each saved file. Check the same source and resume time on the TV.
The default library and watch history live in `~/.local/share/rpimc/library.db`.
Keep media outside `~/rpimc/web` and `~/rpimc/packaging/pi`, which deploys mirror
with deletion.

## Stream from a PC (optional)

[Streetlight](https://github.com/s4njee/streetlight) shows a computer's
desktop and games on the TV. On a Pi 5, build its viewer after step 3. The
first build takes a while.

```sh
ssh -t "$PI" 'rpimc/packaging/pi/streetlight-build.sh'
ssh -t "$PI" 'sudo systemctl restart rpimc.service'
```

**Stream** then appears in the menu. The computer runs `streetlight-host`,
from a version that matches the commit pinned in the script. Open Streetlight,
pick the computer and approve the PIN there once. Use a gamepad, or a keyboard
and mouse. To return to rpimc, hold Select + Start on the gamepad for two
seconds, hold Ctrl+Alt+Shift+Q, or press Back on a CEC remote.

## TV controls

Use the D-pad, OK and Back on a CEC remote or a supported gamepad. On a
keyboard use the arrow keys, Enter and Esc. On a gamepad, use the bottom
face button for OK and the right face button for Back.

- In the library, OK opens details. On an episode it opens actions for
  playback, resume and watched status.
- During playback, OK pauses or resumes. Left and Right seek. Down opens
  playback controls. Back closes those controls, then returns to the library
  on the next press.

CEC needs a TV that forwards remote keys and a Linux CEC input device on
the Pi. The service journal lists each remote or gamepad it opens. For
developer tools, add `?dev` to the kiosk URL to enable F for the FPS meter
and G for the navigation benchmark.

## Games

Add a folder of games in **Settings → Sources** with the kind **Games**. A
network share named `games`, `roms` or `emulation` gets that kind by itself.
Inside it, keep each console's games in a folder of its own, such as `snes`,
`gba`, `psx` or `arcade`. rpimc sorts games by folder first, then by file
type. A `.zip` or a disc image outside a console's folder is listed under
**Other**.

OK starts a game in retroZ, a separate program under its own licence (GPL-2.0).
Leave it by holding Select and Start on the gamepad for two seconds, holding
Ctrl+Alt+Shift+Q on a keyboard for two seconds, or pressing Back on the TV remote.
retroZ's own menu opens with the gamepad's Guide button or Esc.

- Some consoles need BIOS files, for example Sega CD. Put them on the Pi in
  `~/.local/share/retroZ/retroZ/system`. The
  [retroZ README](https://github.com/s4njee/retroZ#readme) lists them.
- retroZ runs with its Vulkan renderer, because the Pi 5's graphics have no
  desktop OpenGL 3.3. Systems that need OpenGL, such as the Nintendo 64, do
  not start yet.
- `[games]` in `config.toml` changes the program, its arguments and its
  environment.
- To update retroZ, run
  `ssh -t "$PI" 'rpimc/packaging/pi/install.sh --update-games'`.

### Apply changes from the TV

Save provider keys or preferences in Settings. A successful phone submission
closes the pairing code on the TV. Settings shows key status and the provider
queue. If a key is rejected, replace it and choose **Restart rpimc** while
playback is idle. rpimc reloads the saved settings and continues with the
queued titles. The next playback uses the saved audio and HDR preferences.

## Updates and troubleshooting

| Command from the build computer | Effect on the Pi |
| --- | --- |
| `ssh -t "$PI" 'rpimc/packaging/pi/install.sh --dry-run'` | Preview system changes using the already copied installer. No deployment, installation or restart. |
| `tools/deploy.sh --install-check` | **Deploys files**, creates missing config, previews system changes and **restarts an enabled service**. |
| `tools/deploy.sh` | Updates binaries, UI and packaging, then restarts an enabled service. |
| `tools/deploy.sh --no-web` | Updates binaries and packaging, preserves the deployed UI and restarts an enabled service. |
| `tools/deploy.sh --install` | Also applies package, helper, HDR player, retroZ and boot service changes. |

These commands use the exported `PI` from step 1. The default is `raspberrypi.local`.
To diagnose a blank screen or apply a config change, use SSH.

```sh
ssh -t "$PI" 'sudo systemctl status rpimc.service --no-pager'
ssh -t "$PI" 'sudo journalctl -b -u rpimc.service -n 100 --no-pager'
ssh -t "$PI" 'sudo systemctl restart rpimc.service'
```

### Recover a missing menu

Local playback can start without a network connection. Deploy with
`--install` once to update an older systemd unit. If a configured LAN address
is unavailable, the kiosk uses loopback while the service retries the LAN
address in the background.

| Journal entry | What to do |
| --- | --- |
| `Invalid TOML or setting` | Edit the named file at the reported line. Check quotes, section names and value types, then restart the service. Keep provider keys in `~/.config/rpimc/secrets.toml`. |
| `Cannot load the kiosk` | Check that `server.web_dir` contains a readable `index.html`. Run `tools/deploy.sh` to restore the full UI. |
| `kiosk UI did not report ready` | rpimc restarts cage and Chromium if the page fails to report ready within 15 seconds. If it repeats, check the display mode, HDMI output and CMA, then redeploy the full UI. |
| `kiosk UI ready` | The page has mounted. The logged time starts at cage launch, so measure power-on time separately. |

To return the display to the console, use
`ssh -t "$PI" 'sudo systemctl stop rpimc.service'`.
See the [release checklist](backlog-polish.md) for playback and performance checks.
