#!/usr/bin/env bash
# Build rpimc for the Pi and install it there.
#
#   tools/deploy.sh                  # cross-build, build the UI, copy, restart the service
#   tools/deploy.sh --no-web         # skip the UI build (Rust-only change)
#   tools/deploy.sh --install-check  # copy only, and show what a full install would change
#   tools/deploy.sh --install        # full install: packages, CMA, HDR player, boot service
#
# PI is the Pi's address: export PI=raspberrypi.local
# For developers: it installs a build of this checkout the way a release
# installs (tools/package.sh, then packaging/pi/install.sh on the Pi).
set -euo pipefail
cd "$(dirname "$0")/.."

host=${PI:?set PI to your Pi, e.g. PI=raspberrypi.local}
web=1
install=
for arg in "$@"; do
  case $arg in
    --no-web) web=0 ;;
    --install) install=run ;;
    --install-check) install=check ;;
    *) echo "usage: $0 [--no-web] [--install | --install-check]" >&2; exit 2 ;;
  esac
done

cargo pi
[[ $web == 1 ]] && tools/web-build.sh

package=target/package/rpimc
tools/package.sh "$package"
staged=.cache/rpimc/deploy
ssh "$host" "mkdir -p $staged"
rsync -az --delete "$package/" "$host:$staged/"

case $install in
  run) ssh -t "$host" "$staged/packaging/pi/install.sh" ;;
  check) ssh -t "$host" "$staged/packaging/pi/install.sh --dry-run" ;;
  *) ssh -t "$host" "$staged/packaging/pi/install.sh --files-only" ;;
esac
