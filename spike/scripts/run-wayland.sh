#!/usr/bin/env bash
# Setup B: cage owns the display; the webview and mpv are both Wayland
# clients, and mpv's window covers the webview while it plays.
#
#   scripts/run-wayland.sh                        # Chromium, 4K output, 1080p UI (default)
#   MODE=1920x1080@60 SCALE=1 scripts/run-wayland.sh
#   UI_CMD="cog --platform=wl {url}" scripts/run-wayland.sh    # WPE instead
#   QUERY='?bench&label=x' scripts/run-wayland.sh              # benchmark on load
set -euo pipefail
cd "$(dirname "$0")/.."

profile=${PROFILE:-mpv-dmabuf-wayland}
ui=${UI_CMD:-$(MODE=${MODE:-3840x2160@60} SCALE=${SCALE:-2} scripts/chromium-cmd)}
# Over SSH there is no logind seat session, so take the seat from seatd.
export LIBSEAT_BACKEND=${LIBSEAT_BACKEND:-seatd}
exec cage -d -s -- python3 backend/server.py --profile "$profile" --ui-cmd "$ui" "$@"
