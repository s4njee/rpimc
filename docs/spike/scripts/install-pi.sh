#!/usr/bin/env bash
# Install everything the spike needs on Raspberry Pi OS Trixie Lite (64-bit).
# Run on the Pi: ./scripts/install-pi.sh [--cma]
#
# --cma raises the display's contiguous memory pool from the stock 64 MB to
# 512 MB (needs a reboot). A 4K compositor needs two 33 MB scanout buffers
# while the console keeps its own 4K framebuffer, so 64 MB runs out: cage
# fails with "Swapchain for output 'HDMI-A-1' failed test".
set -euo pipefail

if [[ ${1:-} == --cma ]]; then
  config=/boot/firmware/config.txt
  if grep -q '^dtoverlay=vc4-kms-v3d,cma-' "$config"; then
    echo "CMA already set: $(grep '^dtoverlay=vc4-kms-v3d' "$config")"
  else
    sudo cp "$config" "$config.rpimc-backup"
    sudo sed -i 's/^dtoverlay=vc4-kms-v3d$/dtoverlay=vc4-kms-v3d,cma-512/' "$config"
    echo "set: $(grep '^dtoverlay=vc4-kms-v3d' "$config") (backup at $config.rpimc-backup); reboot to apply"
  fi
  exit 0
fi

packages=(
  cog                         # WPE WebKit launcher with a bare-KMS (drm) platform: setup A
  cage seatd                  # minimal Wayland kiosk compositor + seat daemon for SSH launches: setup B
  chromium                    # the other webview to compare under cage
  mpv ffmpeg                  # Raspberry Pi's +rpt FFmpeg drives the HEVC decoder
  kodi                        # the one engine Atrium saw play 4K HEVC cleanly
  pipewire wireplumber pipewire-pulse
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav   # WPE's <video> path (v4l2codecs)
)

sudo apt-get update
sudo apt-get install -y --no-install-recommends "${packages[@]}"

# Cage takes its seat from seatd when launched outside a logind seat session
# (over SSH); Debian's seatd.service grants it to the video group.
sudo systemctl enable --now seatd.service
groups "$USER" | grep -qw video || sudo usermod -aG video "$USER"
groups "$USER" | grep -qw render || sudo usermod -aG render "$USER"
groups "$USER" | grep -qw input || sudo usermod -aG input "$USER"   # libinput keyboards for cog/cage

# PipeWire is a user service; linger keeps it running with nobody logged in
# on the console, which is how the spike is always launched.
sudo loginctl enable-linger "$USER"
systemctl --user enable --now pipewire.socket wireplumber.service pipewire-pulse.socket 2>/dev/null || true

echo
echo "installed:"
for p in cog cage chromium mpv kodi; do printf '  %-9s %s\n' "$p" "$(dpkg-query -W -f='${Version}' "$p" 2>/dev/null || echo missing)"; done
