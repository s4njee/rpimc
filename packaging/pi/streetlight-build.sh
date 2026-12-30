#!/usr/bin/env bash
# packaging/pi/streetlight-build.sh — optional: the Streetlight viewer, which
# shows a PC's desktop and games on the TV (https://github.com/s4njee/streetlight).
#
# Runs ON the Pi as the user rpimc runs as. Builds the viewer at a pinned
# commit and installs it to /opt/rpimc-streetlight; rpimc then shows Stream in
# its menu. Needs a Pi 5: the viewer takes HEVC up to 4K60 from the PC. Expect
# a long first build. A stamp skips rebuilding an up-to-date install.
#
#   packaging/pi/streetlight-build.sh [--force] [--dry-run]
#
# To remove it: sudo rm -r /opt/rpimc-streetlight
set -euo pipefail

# Pinned: the viewer and the PC's host must speak the same protocol, so bump
# this together with the host.
REPO=https://github.com/s4njee/streetlight.git
COMMIT=6c29dcd8de26df7cae100b9921c8d20d0b735400

PREFIX=/opt/rpimc-streetlight  # [streetlight] client in config.toml
SRC="$HOME/.cache/rpimc/streetlight"
STAMP="$PREFIX/share/build"
GL="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/streetlight-gl.c"

# From Streetlight's docs/PI.md and scripts/deb-package.sh. FFmpeg must be
# Raspberry Pi's own, which has the hardware decoder; Raspberry Pi OS has it.
DEPS=(
  build-essential git clang libclang-dev cmake ninja-build pkg-config
  libgtk-4-dev libwebkitgtk-6.0-dev libavcodec-dev libavutil-dev libswscale-dev
  libepoxy-dev libopus-dev libasound2-dev libudev-dev libwayland-dev pipewire-alsa
)

force=0
dry=0
for arg in "$@"; do
  case $arg in
    --force) force=1 ;;
    --dry-run) dry=1 ;;
    -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
    *) echo "streetlight-build.sh: unknown argument $arg" >&2; exit 2 ;;
  esac
done
log() { printf '== %s\n' "$*"; }
run() {
  if [[ $dry == 1 ]]; then printf '+ %s\n' "$*"; else "$@"; fi
}

if [[ $(id -u) -eq 0 ]]; then
  echo "streetlight-build.sh: run as the user rpimc runs as, not root" >&2
  exit 2
fi
want="$COMMIT $(sha256sum "$GL" "${BASH_SOURCE[0]}" | cut -c1-16 | tr '\n' ' ')"
if [[ $force == 0 && -x $PREFIX/bin/streetlight-client && "$(cat "$STAMP" 2>/dev/null)" == "$want" ]]; then
  log "Streetlight viewer up to date: $PREFIX/bin/streetlight-client"
  exit 0
fi

log "build dependencies"
[[ -x $HOME/.cargo/bin/rustup ]] && PATH="$HOME/.cargo/bin:$PATH"
command -v rustup >/dev/null || DEPS+=(rustup)
# --no-remove: stop rather than replace something else on this Pi.
run sudo apt-get install -y --no-install-recommends --no-remove "${DEPS[@]}"
run rustup toolchain install stable --profile minimal

log "Streetlight ${COMMIT:0:7} -> $SRC"
if [[ ! -d $SRC/.git ]]; then
  run git init --quiet "$SRC"
fi
run git -C "$SRC" fetch --quiet --depth 1 "$REPO" "$COMMIT"
run git -C "$SRC" checkout --quiet --force --detach "$COMMIT"

# Linking needs about 2 GB a job; one job on a 4 GB Pi, as Streetlight tests it.
jobs=$(( $(awk '/MemTotal/{print int($2 / 1024)}' /proc/meminfo) / 3072 ))
(( jobs < 1 )) && jobs=1
(( jobs > $(nproc) )) && jobs=$(nproc)
log "build (-j$jobs)"
run nice -n 10 cargo +stable build --locked --release -j "$jobs" \
  --manifest-path "$SRC/Cargo.toml" -p streetlight-client --features webview

log "install -> $PREFIX"
run cc -shared -fPIC -O2 -Wall -o "$SRC/target/streetlight-gl.so" "$GL" -lepoxy -ldl
launcher="$SRC/target/launcher"
if [[ $dry == 0 ]]; then
  cat > "$launcher" <<EOL
#!/bin/sh
# Why the preload: see packaging/pi/streetlight-gl.c in rpimc.
LD_PRELOAD=$PREFIX/lib/streetlight-gl.so exec $PREFIX/lib/streetlight-client "\$@"
EOL
fi
run sudo install -D -m 0755 "$SRC/target/release/streetlight-client" "$PREFIX/lib/streetlight-client"
run sudo install -D -m 0644 "$SRC/target/streetlight-gl.so" "$PREFIX/lib/streetlight-gl.so"
run sudo install -D -m 0755 "$launcher" "$PREFIX/bin/streetlight-client"
run sudo install -D -m 0644 "$SRC/LICENSE-MIT" "$PREFIX/share/LICENSE-MIT"
if [[ $dry == 0 ]]; then
  printf '%s\n' "$want" | sudo tee "$STAMP" >/dev/null
fi
log "done: reopen the menus (or restart rpimc) to see Stream"
