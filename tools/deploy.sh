#!/usr/bin/env bash
# Build rpimc for the Pi and install it there.
#
#   tools/deploy.sh             # cross-build, build the UI, copy, restart the service
#   tools/deploy.sh --no-web    # skip the UI build (Rust-only change)
#   tools/deploy.sh --service   # also install/refresh the systemd unit and enable it
#
# Installs to ~/rpimc/{bin,web} on the Pi; the config at
# ~/.config/rpimc/config.toml is created once and never overwritten.
set -euo pipefail
cd "$(dirname "$0")/.."

host=${PI:-neo.local}
web=1
service=0
for arg in "$@"; do
  case $arg in
    --no-web) web=0 ;;
    --service) service=1 ;;
    *) echo "usage: $0 [--no-web] [--service]" >&2; exit 2 ;;
  esac
done

cargo pi
[[ $web == 1 ]] && tools/web-build.sh

ssh "$host" 'mkdir -p rpimc/bin rpimc/web .config/rpimc'
rsync -az target/aarch64-unknown-linux-gnu/release/rpimc "$host:rpimc/bin/rpimc"
rsync -az --delete web/dist/ "$host:rpimc/web/"

# First deploy only: the config is the owner's to edit afterwards.
ssh "$host" 'test -f .config/rpimc/config.toml' || \
  sed "s|@HOME@|$(ssh "$host" 'echo $HOME')|g" packaging/pi/config.toml | ssh "$host" 'cat > .config/rpimc/config.toml'

if [[ $service == 1 ]]; then
  read -r user uid home < <(ssh "$host" 'echo "$USER $(id -u) $HOME"')
  sed -e "s|@USER@|$user|g" -e "s|@UID@|$uid|g" -e "s|@HOME@|$home|g" packaging/pi/rpimc.service |
    ssh "$host" 'sudo tee /etc/systemd/system/rpimc.service >/dev/null && sudo systemctl daemon-reload && sudo systemctl enable rpimc.service'
fi

if ssh "$host" 'systemctl is-enabled --quiet rpimc.service 2>/dev/null'; then
  ssh "$host" 'sudo systemctl restart rpimc.service'
  echo "restarted rpimc.service on $host"
else
  echo "installed on $host (service not enabled: tools/deploy.sh --service)"
fi
