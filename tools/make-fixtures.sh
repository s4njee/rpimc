#!/usr/bin/env bash
# Generate the playback acceptance clips in spike/fixtures/clips, or under
# RPIMC_CLIP_DIR. SECONDS_LONG controls the length of new clips (default 30).
set -euo pipefail
if (($#)); then
  echo 'usage: tools/make-fixtures.sh' >&2
  exit 2
fi
if [[ -n ${RPIMC_CLIP_DIR:-} && $RPIMC_CLIP_DIR != /* ]]; then
  export RPIMC_CLIP_DIR="$PWD/$RPIMC_CLIP_DIR"
fi
exec "$(dirname "$0")/../spike/scripts/make-fixtures.sh" --acceptance
