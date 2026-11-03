#!/usr/bin/env bash
# Desktop development: open http://localhost:8787 in any browser. Playback
# opens a normal mpv window.
set -euo pipefail
cd "$(dirname "$0")/.."
exec python3 backend/server.py --profile "${PROFILE:-dev}" "$@"
