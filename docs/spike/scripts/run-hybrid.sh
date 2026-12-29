#!/usr/bin/env bash
# Setup B with handoff: the backend runs *outside* cage and launches
# cage + Chromium as the UI. SDR plays inside cage (mpv-dmabuf-wayland); HDR
# profiles with handoff=true stop cage entirely so the patched mpv can drive
# KMS itself, then restart it. This is the shape rpimc itself would take.
#
#   scripts/run-hybrid.sh                          # SDR by default
#   PROFILE=mpv-hdr-plane scripts/run-hybrid.sh    # HDR via handoff
set -euo pipefail
cd "$(dirname "$0")/.."

profile=${PROFILE:-mpv-dmabuf-wayland}
chromium=$(MODE=${MODE:-3840x2160@60} SCALE=${SCALE:-2} scripts/chromium-cmd)
ui=${UI_CMD:-"cage -d -s -- $chromium"}
# cage takes the seat from seatd over SSH. Never export WAYLAND_DISPLAY here:
# cage would see it and try to run nested inside another compositor.
export LIBSEAT_BACKEND=${LIBSEAT_BACKEND:-seatd}
unset WAYLAND_DISPLAY
exec python3 backend/server.py --profile "$profile" --ui-cmd "$ui" "$@"
