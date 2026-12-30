#!/usr/bin/env bash
# Prepare a Raspberry Pi 4 or 5 (Raspberry Pi OS Trixie Lite) for rpimc. Runs ON
# the Pi as the user rpimc runs as; tools/deploy.sh --install copies this
# folder over and runs it. Idempotent: a second run changes nothing.
#
#   packaging/pi/install.sh [--dry-run] [--no-mpv] [--no-games] [--update-games] [--no-service]
#
#   --dry-run     print what would change, change nothing
#   --no-mpv      skip building the HDR player (several minutes)
#   --no-games    skip installing retroZ, which plays games
#   --update-games  replace retroZ with its newest build
#   --no-service  do not install the boot service
#
# What it does (plan.md story F0.3, F0.6):
#   - apt packages for cage, Chromium, mpv, ffmpeg, PipeWire
#   - the user in video, render and input; seatd running; lingering on, so
#     PipeWire and cage's runtime dir exist with nobody logged in
#   - CMA raised to 512 MB in config.txt (a 4K compositor runs out at 64)
#   - the HDR player (mpv + Atrium's overlay-hdr.patch) in /opt/rpimc-mpv
#   - retroZ, a separate program that plays games, in /opt/retroz
#   - NFS/SMB clients and the share mount helper, with a sudoers rule for
#     that one binary (plan.md L1.2)
#   - /etc/systemd/system/rpimc.service, enabled at boot
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

dry=0
mpv=1
games=1
update_games=0
service=1
for arg in "$@"; do
  case $arg in
    --dry-run) dry=1 ;;
    --no-mpv) mpv=0 ;;
    --no-games) games=0 ;;
    --update-games) update_games=1 ;;
    --no-service) service=0 ;;
    -h|--help) sed -n '2,23p' "$0"; exit 0 ;;
    *) echo "install.sh: unknown argument $arg" >&2; exit 2 ;;
  esac
done
if [[ $(id -u) -eq 0 ]]; then
  echo "install.sh: run as the user rpimc runs as (it uses sudo where needed)" >&2
  exit 2
fi

changed=0
reboot=0
log() { printf '== %s\n' "$*"; }
# change "what" cmd...: runs cmd (or prints it in a dry run) and counts it.
change() {
  local what=$1
  shift
  changed=$((changed + 1))
  if [[ $dry == 1 ]]; then
    printf '   would %s\n' "$what"
  else
    printf '   %s\n' "$what"
    "$@"
  fi
}

# install_sudoers RULE FILE: checks the rule with visudo before it can take
# effect, then installs it root-owned and read-only.
install_sudoers() {
  local tmp rc
  tmp=$(mktemp)
  printf '%s\n' "$1" > "$tmp"
  sudo visudo -cf "$tmp" >/dev/null && sudo install -o root -g root -m 0440 "$tmp" "$2"
  rc=$?
  rm -f "$tmp"
  return $rc
}

# install_retroz DIR: downloads retroZ's newest build, checks it against the
# checksum published beside it and unpacks it to DIR. A failure leaves the
# installed copy alone. Unpacked, it needs no FUSE.
install_retroz() {
  local dir=$1 tmp rc=0
  local name=retroZ-continuous-$(uname -m).AppImage
  local url=https://github.com/s4njee/retroZ/releases/download/continuous
  tmp=$(mktemp -d -p "$HOME")
  (
    cd "$tmp" &&
      curl -fsSL --retry 3 -O "$url/$name" -O "$url/$name.sha256" &&
      sha256sum -c --quiet "$name.sha256" &&
      chmod +x "$name" && "./$name" --appimage-extract >/dev/null &&
      sudo rm -rf "$dir.new" &&
      sudo cp -r squashfs-root "$dir.new" &&
      sudo chown -R root:root "$dir.new" &&
      sudo chmod -R u=rwX,go=rX "$dir.new" &&
      sudo rm -rf "$dir" && sudo mv "$dir.new" "$dir"
  ) || rc=$?
  rm -rf "$tmp"
  return $rc
}

user=$(id -un)
uid=$(id -u)
home=$HOME

log "packages"
packages=(ca-certificates cage seatd chromium mpv ffmpeg wlr-randr pipewire wireplumber pipewire-pulse
  nfs-common cifs-utils smbclient avahi-utils)
if [[ $games == 1 ]]; then
  packages+=(curl libcurl4t64 libssl3t64 libgl1 libopengl0 libvulkan1 mesa-vulkan-drivers)
fi
missing=()
for p in "${packages[@]}"; do
  dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q "install ok installed" || missing+=("$p")
done
if ((${#missing[@]})); then
  change "install ${missing[*]}" sudo apt-get install -y --no-install-recommends "${missing[@]}"
fi

log "groups, seat and lingering"
for g in video render input; do
  id -nG "$user" | tr ' ' '\n' | grep -qx "$g" || { change "add $user to $g" sudo usermod -aG "$g" "$user"; reboot=1; }
done
systemctl is-enabled --quiet seatd.service 2>/dev/null || change "enable seatd" sudo systemctl enable --now seatd.service
[[ -e /var/lib/systemd/linger/$user ]] || change "enable lingering for $user" sudo loginctl enable-linger "$user"

log "display memory (CMA)"
config=/boot/firmware/config.txt
if grep -q '^dtoverlay=vc4-kms-v3d,cma-512' "$config"; then
  :
elif grep -q '^dtoverlay=vc4-kms-v3d$' "$config"; then
  change "set cma-512 in $config (backup: $config.rpimc-backup)" \
    sudo sh -c "cp '$config' '$config.rpimc-backup' && sed -i 's/^dtoverlay=vc4-kms-v3d$/dtoverlay=vc4-kms-v3d,cma-512/' '$config'"
  reboot=1
else
  echo "   $config has an unexpected vc4-kms-v3d line; set cma-512 by hand:" >&2
  grep -n 'vc4-kms-v3d' "$config" >&2 || true
fi

if [[ $mpv == 1 ]]; then
  log "HDR player"
  # mpv-build.sh checks its own stamp and says when it is up to date.
  plan=$("$here/mpv-build.sh" --dry-run)
  if ! grep -q "up to date" <<<"$plan"; then
    changed=$((changed + 1))
    if [[ $dry == 1 ]]; then
      echo "   would build mpv + overlay-hdr.patch into /opt/rpimc-mpv (several minutes):"
      sed 's/^/     /' <<<"$plan"
    else
      "$here/mpv-build.sh"
    fi
  fi
fi

if [[ $games == 1 ]]; then
  log "retroZ (games)"
  if [[ ! -x /opt/retroz/AppRun || $update_games == 1 ]]; then
    change "install retroZ's newest build in /opt/retroz" install_retroz /opt/retroz ||
      echo "   retroZ was not installed; games need it. Run this again to retry." >&2
  fi
fi

log "share mount helper"
helper_src="$home/rpimc/bin/rpimc-mount"
helper=/usr/local/libexec/rpimc-mount
if [[ -f $helper_src ]]; then
  if ! cmp -s "$helper_src" "$helper" 2>/dev/null; then
    change "install $helper (root-owned)" sudo install -D -o root -g root -m 0755 "$helper_src" "$helper"
  fi
  # The rpimc user may run the helper as root, and nothing else; the helper
  # checks its own arguments.
  rule="$user ALL=(root) NOPASSWD: $helper"
  sudoers=/etc/sudoers.d/rpimc-mount
  if [[ "$(sudo cat "$sudoers" 2>/dev/null)" != "$rule" ]]; then
    change "write $sudoers" install_sudoers "$rule" "$sudoers"
  fi
else
  echo "   $helper_src missing: run tools/deploy.sh first"
fi

if [[ $service == 1 ]]; then
  log "boot service"
  unit=/etc/systemd/system/rpimc.service
  rendered=$(sed -e "s|@USER@|$user|g" -e "s|@UID@|$uid|g" -e "s|@HOME@|$home|g" "$here/rpimc.service")
  if [[ ! -f $unit ]] || [[ "$(cat "$unit")" != "$rendered" ]]; then
    change "write $unit" sudo sh -c "printf '%s\n' \"\$1\" > '$unit' && systemctl daemon-reload" _ "$rendered"
  fi
  systemctl is-enabled --quiet rpimc.service 2>/dev/null || change "enable rpimc.service at boot" sudo systemctl enable rpimc.service
fi

echo
if [[ $changed == 0 ]]; then
  echo "nothing to change"
elif [[ $dry == 1 ]]; then
  echo "$changed change(s) pending (dry run)"
else
  echo "$changed change(s) made"
fi
if [[ $reboot == 1 ]]; then
  echo "reboot to apply the group and CMA changes"
fi
