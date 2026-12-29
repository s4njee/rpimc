#!/usr/bin/env bash
# Setup A: the webview owns the display directly (Cog's DRM platform, no
# compositor). Profiles with handoff=true stop Cog, play, and restart it.
#
#   scripts/run-drm.sh
#   PROFILE=kodi-gbm scripts/run-drm.sh
#   QUERY='?bench&label=cog-drm' scripts/run-drm.sh     # benchmark on load
#
# Run with the console free: no desktop session, nothing else holding KMS.
# Measured on the Pi 5: WPE manages ~10 fps navigating the poster grid here
# (Chromium under cage: 60), so this setup is kept for comparison only.
set -euo pipefail
cd "$(dirname "$0")/.."

profile=${PROFILE:-mpv-drm-copy}
# 4K output made WPE far slower still (~4 fps); render the UI at 1080p.
export COG_PLATFORM_DRM_VIDEO_MODE=${COG_PLATFORM_DRM_VIDEO_MODE:-1920x1080}
ui=${UI_CMD:-"cog --platform=drm --platform-params=renderer=gles '{url}${QUERY:-}'"}
exec python3 backend/server.py --profile "$profile" --ui-cmd "$ui" "$@"
