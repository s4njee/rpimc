#!/usr/bin/env bash
# Build rpimc for the Pi and install it there.
#
#   tools/deploy.sh                  # cross-build, build the UI, copy, restart the service
#   tools/deploy.sh --no-web         # skip the UI build (Rust-only change)
#   tools/deploy.sh --install-check  # also show what packaging/pi/install.sh would change
#   tools/deploy.sh --install        # also run it: packages, CMA, HDR player, boot service
#
# PI is the Pi's address: export PI=raspberrypi.local
# Installs to ~/rpimc/{bin,web,packaging} on the Pi; the config at
# ~/.config/rpimc/config.toml is created once and never overwritten.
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

ssh "$host" 'mkdir -p rpimc/bin rpimc/web rpimc/packaging .config/rpimc'
rsync -az target/aarch64-unknown-linux-gnu/release/{rpimc,rpimc-mount} "$host:rpimc/bin/"
rsync -az --delete web/dist/ "$host:rpimc/web/"
rsync -az --delete packaging/pi/ "$host:rpimc/packaging/pi/"

# First deploy only: the config is the owner's to edit afterwards.
ssh "$host" 'test -f .config/rpimc/config.toml' || \
  sed "s|@HOME@|$(ssh "$host" 'echo $HOME')|g" packaging/pi/config.toml | ssh "$host" 'cat > .config/rpimc/config.toml'

case $install in
  run) ssh -t "$host" 'rpimc/packaging/pi/install.sh' ;;
  check) ssh "$host" 'rpimc/packaging/pi/install.sh --dry-run' ;;
esac

if ssh "$host" 'systemctl is-enabled --quiet rpimc.service 2>/dev/null'; then
  ssh "$host" 'sudo systemctl restart rpimc.service'
  echo "restarted rpimc.service on $host"
else
  echo "installed on $host (no boot service yet: tools/deploy.sh --install)"
fi
