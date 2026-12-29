#!/usr/bin/env bash
# Install or update rpimc on a Raspberry Pi 5 (Raspberry Pi OS Trixie Lite,
# 64-bit). Run it ON the Pi, as the user rpimc should run as (not root).
#
#   install.sh                  install the latest release, or update to it
#   install.sh --version v0.1.0 that release instead
#   install.sh --lan            let phones and browsers on the network connect
#                               (each pairs with a code from the TV)
#   install.sh --dry-run        print what would change, change nothing
#   install.sh --build-mpv      build the HDR player here, not the one supplied
#   install.sh --no-mpv         no HDR player: HDR films play washed out
#   install.sh --no-service     do not start at boot
#   install.sh --files-only     only the program and its service (developers)
#   install.sh --uninstall      remove rpimc; --purge also removes its settings
#                               and library (never your media)
#
# Run from an unpacked release it installs that; on its own it downloads one
# and checks it. Idempotent: a second run changes nothing. It sets up:
#   - apt packages for cage, Chromium, mpv, ffmpeg, PipeWire, NFS and SMB
#   - the user in video, render and input; seatd running; lingering on, so
#     PipeWire and cage's runtime dir exist with nobody logged in
#   - CMA raised to 512 MB in config.txt (a 4K compositor runs out at 64)
#   - rpimc in /opt/rpimc, its HDR player in /opt/rpimc-mpv
#   - the share mount helper, with a sudoers rule for that one binary
#   - ~/.config/rpimc/config.toml, once: it is yours to edit
#   - rpimc.service, enabled at boot
set -euo pipefail

repo=https://github.com/s4njee/rpimc
asset=rpimc-aarch64.tar.gz
# Tests install into a scratch folder with stand-ins for the system commands.
root=${RPIMC_TEST_ROOT:-}

usage() { sed -n '2,/^# and checks it/p' "$0" | sed '$d; s/^# \{0,1\}//'; }

args=("$@")
dry=0 mpv=supplied service=1 files_only=0 lan=0 uninstall=0 purge=0 version=
while (($#)); do
  case $1 in
    --dry-run) dry=1 ;;
    --build-mpv) mpv=build ;;
    --no-mpv) mpv=none ;;
    --no-service) service=0 ;;
    --files-only) files_only=1 ;;
    --lan) lan=1 ;;
    --uninstall) uninstall=1 ;;
    --purge) purge=1 ;;
    --version) version=${2:?--version needs a release, e.g. v0.1.0}; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "install.sh: unknown argument $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done
if [[ $(id -u) -eq 0 ]]; then
  echo "install.sh: run as the user rpimc should run as (it uses sudo where needed)" >&2
  exit 2
fi
if [[ $purge == 1 && $uninstall == 0 ]]; then
  echo "install.sh: --purge only goes with --uninstall" >&2
  exit 2
fi

user=$(id -un)
uid=$(id -u)
home=$HOME
prefix=$root/opt/rpimc
mpv_prefix=$root/opt/rpimc-mpv
helper=$root/usr/local/libexec/rpimc-mount
sudoers=$root/etc/sudoers.d/rpimc-mount
unit=$root/etc/systemd/system/rpimc.service
settings=$home/.config/rpimc/config.toml

changed=0
reboot=0
log() { printf '== %s\n' "$*"; }
note() { printf '   %s\n' "$*"; }
# change "what" cmd...: runs cmd (or prints it in a dry run) and counts it.
change() {
  local what=$1
  shift
  changed=$((changed + 1))
  if [[ $dry == 1 ]]; then
    note "would $what"
  else
    note "$what"
    "$@"
  fi
}

# ---- uninstall

unmount_shares() {
  local target
  while read -r target; do
    sudo umount "$target" || sudo umount -l "$target"
  done < <(awk '$2 ~ "^/media/rpimc/" {print $2}' /proc/mounts)
}

if [[ $uninstall == 1 ]]; then
  log "removing rpimc"
  if [[ -f $unit ]]; then
    change "stop and remove rpimc.service" sudo sh -c "systemctl disable --now rpimc.service; rm -f '$unit'; systemctl daemon-reload"
  fi
  if grep -q ' /media/rpimc/' /proc/mounts; then
    change "unmount network shares" unmount_shares
  fi
  for path in "$sudoers" "$helper" "$prefix" "$mpv_prefix"; do
    # sudoers.d is not readable without root.
    if sudo test -e "$path"; then change "remove $path" sudo rm -rf "$path"; fi
  done
  if [[ $purge == 1 ]]; then
    for path in "$home/.config/rpimc" "$home/.local/share/rpimc" "$home/.cache/rpimc"; do
      if [[ -e $path ]]; then change "remove $path" rm -rf "$path"; fi
    done
  else
    note "kept your settings and library (~/.config/rpimc, ~/.local/share/rpimc); --purge removes them"
  fi
  note "kept the apt packages, your groups and cma-512 in config.txt: other things may use them"
  [[ $changed == 0 ]] && echo "nothing to remove"
  exit 0
fi

# ---- find or fetch the release

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
src="$(cd "$here/../.." 2>/dev/null && pwd || true)"
if [[ ! -x $src/bin/rpimc || -n $version ]]; then
  if [[ -n ${RPIMC_FETCHED:-} ]]; then
    echo "install.sh: the download has no bin/rpimc" >&2
    exit 1
  fi
  if [[ $(uname -m) != aarch64 ]]; then
    echo "install.sh: releases are for 64-bit Raspberry Pi OS; this machine is $(uname -m)" >&2
    exit 1
  fi
  if [[ -n $version ]]; then
    url=$repo/releases/download/$version
  else
    url=$repo/releases/latest/download
  fi
  log "downloading ${version:-the latest release}"
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  for f in "$asset" SHA256SUMS; do
    curl -fL --retry 3 --progress-bar -o "$tmp/$f" "$url/$f" || {
      echo "install.sh: could not download $url/$f" >&2
      exit 1
    }
  done
  (cd "$tmp" && grep "  $asset\$" SHA256SUMS | sha256sum --check --strict --quiet) || {
    echo "install.sh: the download is damaged or altered: its checksum is wrong" >&2
    exit 1
  }
  tar -xzf "$tmp/$asset" -C "$tmp"
  # The release's own installer knows what that release needs.
  pass=()
  for ((i = 0; i < ${#args[@]}; i++)); do
    if [[ ${args[i]} == --version ]]; then i=$((i + 1)); else pass+=("${args[i]}"); fi
  done
  RPIMC_FETCHED=1 bash "$tmp/rpimc/packaging/pi/install.sh" "${pass[@]}"
  exit
fi
echo "rpimc $(cat "$src/VERSION")"

if [[ $files_only == 0 ]]; then
  codename=$(. "$root/etc/os-release" && echo "${VERSION_CODENAME:-unknown}")
  if [[ $codename != trixie ]]; then
    echo "install.sh: rpimc needs Raspberry Pi OS Trixie; this is $codename" >&2
    exit 1
  fi

  log "packages"
  packages=(cage seatd chromium mpv ffmpeg wlr-randr pipewire wireplumber pipewire-pulse
    nfs-common cifs-utils smbclient avahi-utils)
  missing=()
  for p in "${packages[@]}"; do
    [[ $(dpkg-query -W -f='${Status}' "$p" 2>/dev/null) == "install ok installed" ]] || missing+=("$p")
  done
  if ((${#missing[@]})); then
    change "install ${missing[*]}" sudo sh -c 'apt-get update -q && apt-get install -y --no-install-recommends "$@"' _ "${missing[@]}"
  fi

  log "groups, seat and lingering"
  for g in video render input; do
    if [[ " $(id -nG "$user") " != *" $g "* ]]; then
      change "add $user to $g" sudo usermod -aG "$g" "$user"
      reboot=1
    fi
  done
  systemctl is-enabled --quiet seatd.service 2>/dev/null || change "enable seatd" sudo systemctl enable --now seatd.service
  [[ -e $root/var/lib/systemd/linger/$user ]] || change "enable lingering for $user" sudo loginctl enable-linger "$user"

  log "display memory (CMA)"
  config=$root/boot/firmware/config.txt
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
fi

# ---- the program

# swap_in FROM TO: replaces a root-owned folder in one rename, so a power cut
# leaves the old one or the new one.
swap_in() {
  sudo rm -rf "$2.new" "$2.old"
  sudo mkdir -p "$(dirname "$2")"
  sudo cp -r --no-preserve=ownership "$1" "$2.new"
  sudo chmod -R u=rwX,go=rX "$2.new"
  if [[ -e $2 ]]; then sudo mv "$2" "$2.old"; fi
  sudo mv "$2.new" "$2"
  sudo rm -rf "$2.old"
}

log "program"
app_changed=0
if ! diff -rq "$src" "$prefix" >/dev/null 2>&1; then
  # Everything but the HDR player, which has its own folder.
  staged=$(mktemp -d)
  (cd "$src" && find . -mindepth 1 -maxdepth 1 ! -name mpv -exec cp -r {} "$staged/" \;)
  if ! diff -rq "$staged" "$prefix" >/dev/null 2>&1; then
    app_changed=1
    change "install rpimc $(cat "$src/VERSION") in $prefix" swap_in "$staged" "$prefix"
  fi
  rm -rf "$staged"
fi

build_mpv() {
  # mpv-build.sh checks its own stamp and says when it is up to date.
  local plan
  plan=$("$here/mpv-build.sh" --dry-run)
  grep -q "up to date" <<<"$plan" && return
  changed=$((changed + 1))
  if [[ $dry == 1 ]]; then
    note "would build mpv + overlay-hdr.patch into $mpv_prefix (several minutes)"
  else
    "$here/mpv-build.sh"
  fi
}

if [[ $files_only == 0 && $mpv != none ]]; then
  log "HDR player"
  stamp=share/rpimc-mpv-build
  if [[ $mpv == build || ! -d $src/mpv ]]; then
    build_mpv
  elif ! cmp -s "$src/mpv/$stamp" "$mpv_prefix/$stamp"; then
    change "install the HDR player in $mpv_prefix" swap_in "$src/mpv" "$mpv_prefix"
    # It is linked against the OS's libraries, which move on.
    if [[ $dry == 0 ]] && ! "$mpv_prefix/bin/mpv" --version >/dev/null 2>&1; then
      note "it does not run on this system; building it here instead"
      sudo rm -rf "$mpv_prefix"
      build_mpv
    fi
  fi
fi

# ---- settings

log "settings"
write_settings() {
  mkdir -p "$(dirname "$settings")"
  cp "$here/config.toml" "$settings"
  if [[ $lan == 1 ]]; then sed -i 's/^# listen = /listen = /' "$settings"; fi
}
drop_web_dir() {
  cp "$settings" "$settings.rpimc-backup"
  sed -i "s|^web_dir = \"$home/rpimc/web\"|# &  # now found beside the program|" "$settings"
}
if [[ ! -f $settings ]]; then
  change "write $settings" write_settings
else
  # Before 0.1 the UI lived in ~/rpimc/web; left alone, that would show the
  # old one for ever.
  if grep -qx "web_dir = \"$home/rpimc/web\"" "$settings"; then
    change "drop the old web_dir from $settings (backup beside it)" drop_web_dir
  fi
  if [[ $lan == 1 ]] && ! grep -q '^listen = "0\.0\.0\.0' "$settings"; then
    note "$settings is yours to edit: for --lan, set listen = \"0.0.0.0:8787\" under [server]"
  fi
fi

# ---- share mounting

# install_sudoers RULE FILE: checks the rule with visudo before it can take
# effect, then installs it root-owned and read-only.
install_sudoers() {
  local tmp rc=0
  tmp=$(mktemp)
  printf '%s\n' "$1" > "$tmp"
  sudo visudo -cf "$tmp" >/dev/null && sudo install -D -o root -g root -m 0440 "$tmp" "$2" || rc=$?
  rm -f "$tmp"
  return $rc
}

log "share mount helper"
if ! cmp -s "$src/bin/rpimc-mount" "$helper" 2>/dev/null; then
  change "install $helper (root-owned)" sudo install -D -o root -g root -m 0755 "$src/bin/rpimc-mount" "$helper"
fi
# rpimc's user may run the helper as root, and nothing else; the helper
# checks its own arguments.
rule="$user ALL=(root) NOPASSWD: ${helper#"$root"}"
if [[ "$(sudo cat "$sudoers" 2>/dev/null)" != "$rule" ]]; then
  change "write $sudoers" install_sudoers "$rule" "$sudoers"
fi

# ---- service

if [[ $service == 1 ]]; then
  log "boot service"
  rendered=$(sed -e "s|@USER@|$user|g" -e "s|@UID@|$uid|g" -e "s|@HOME@|$home|g" "$here/rpimc.service")
  if [[ ! -f $unit ]] || [[ "$(cat "$unit")" != "$rendered" ]]; then
    app_changed=1
    change "write $unit" sudo sh -c "mkdir -p \"\$(dirname '$unit')\" && printf '%s\n' \"\$1\" > '$unit' && systemctl daemon-reload" _ "$rendered"
  fi
  systemctl is-enabled --quiet rpimc.service 2>/dev/null || change "enable rpimc.service at boot" sudo systemctl enable rpimc.service
  if [[ $app_changed == 1 ]] && systemctl is-active --quiet rpimc.service 2>/dev/null; then
    change "restart rpimc.service" sudo systemctl restart rpimc.service
  fi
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
  echo "reboot to finish: sudo reboot"
elif [[ $service == 1 && $dry == 0 ]] && ! systemctl is-active --quiet rpimc.service 2>/dev/null; then
  echo "start it now: sudo systemctl start rpimc"
fi
