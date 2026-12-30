#!/usr/bin/env bash
# Build rpimc for the Pi and install it there.
#
#   tools/deploy.sh                  # cross-build, build the UI, copy, restart the service
#   tools/deploy.sh --no-web         # leave the installed UI alone (Rust-only change)
#   tools/deploy.sh --install-check  # deploy and restart, but preview the OS changes
#   tools/deploy.sh --install        # also run it: packages, CMA, HDR player, boot service
#
# Installs to ~/rpimc/{bin,web,packaging} on the Pi; the config at
# ~/.config/rpimc/config.toml is created once and never overwritten. The version
# it replaces is kept (packaging/pi/versions.sh).
set -euo pipefail
cd "$(dirname "$0")/.."

host=${PI:-neo.local}
web=1
install=
for arg in "$@"; do
  case $arg in
    --no-web) web=0 ;;
    --install|--install-check)
      if [[ -n $install ]]; then
        echo "choose only one of --install and --install-check" >&2
        exit 2
      fi
      install=$arg ;;
    *) echo "usage: $0 [--no-web] [--install | --install-check]" >&2; exit 2 ;;
  esac
done

if [[ $install == --install-check ]]; then
  echo "This deploy copies files to $host and restarts an enabled service. Only install.sh runs in dry-run mode." >&2
fi

# Catch a missing Pi-side prerequisite before starting a cross-build.
ssh "$host" '
  if ! command -v rsync >/dev/null; then
    echo "On the Pi, run sudo apt-get update && sudo apt-get install -y rsync" >&2
    exit 1
  fi
'
cargo pi --locked
[[ $web == 1 ]] && tools/web-build.sh

ssh "$host" 'mkdir -p rpimc/bin rpimc/web rpimc/packaging .config/rpimc'
# Keep the installed version and its library: versions.sh restore goes back.
rsync -az packaging/pi/versions.sh "$host:rpimc/versions.sh"
ssh "$host" 'rpimc/versions.sh save'
rsync -az target/aarch64-unknown-linux-gnu/release/{rpimc,rpimc-mount,rpimc-xsfs} "$host:rpimc/bin/"
if [[ $web == 1 ]]; then
  rsync -az --delete web/dist/ "$host:rpimc/web/"
fi
rsync -az --delete packaging/pi/ "$host:rpimc/packaging/pi/"

# Publish a complete config once. A failed SSH command must never be
# mistaken for a missing file, and a concurrent writer must win.
ssh "$host" 'sh -seu' <<'REMOTE'
config=.config/rpimc/config.toml
if [ ! -e "$config" ] && [ ! -L "$config" ]; then
  tmp=$(mktemp "$config.XXXXXX")
  trap 'unlink "$tmp"' EXIT
  sed "s|@HOME@|$HOME|g" rpimc/packaging/pi/config.toml > "$tmp"
  ln "$tmp" "$config"
fi
REMOTE

case $install in
  --install) ssh -t "$host" 'rpimc/packaging/pi/install.sh' ;;
  --install-check) ssh -t "$host" 'rpimc/packaging/pi/install.sh --dry-run' ;;
esac

ssh -t "$host" '
  if systemctl is-enabled --quiet rpimc.service 2>/dev/null; then
    sudo systemctl restart rpimc.service && echo "restarted rpimc.service"
    echo "to go back: ssh -t '"$host"' rpimc/versions.sh restore"
  else
    echo "installed (boot service disabled or missing, use tools/deploy.sh --install)"
  fi
'
