#!/usr/bin/env bash
# Sync the spike to the Pi and fetch results back.
#
#   scripts/deploy.sh push           # copy docs/spike/ (incl. fixtures) to the Pi
#   scripts/deploy.sh pull           # fetch the Pi's results into results/<host>/
#   scripts/deploy.sh run <cmd...>   # run a command in the spike dir on the Pi
# PI is the Pi's address: export PI=raspberrypi.local
set -euo pipefail
cd "$(dirname "$0")/.."

host=${PI:?set PI to your Pi, e.g. PI=raspberrypi.local}
dest=${PI_DIR:-rpimc-spike}

case ${1:-push} in
  push)
    rsync -az --delete --exclude results/ --exclude '*.log' --exclude __pycache__ ./ "$host:$dest/"
    ;;
  pull)
    mkdir -p "results/$host"
    rsync -az "$host:$dest/results/" "results/$host/"
    ;;
  run)
    shift
    ssh -t "$host" "cd $dest && $*"
    ;;
  *)
    echo "usage: $0 push|pull|run <cmd>" >&2
    exit 2
    ;;
esac
