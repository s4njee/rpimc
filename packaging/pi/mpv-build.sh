#!/usr/bin/env bash
#
# packaging/pi/mpv-build.sh — the HDR player: mpv with Atrium's overlay-hdr.patch.
#
# Copied from Atrium (atrium/packaging/pi/mpv-build.sh, plan S6.5) with only
# the install prefix and cache directory changed. Runs ON the Pi as the user
# rpimc runs as; install.sh calls it. Builds mpv at a pinned release with
# packaging/pi/mpv/overlay-hdr.patch (HDR signalling for zero-copy KMS plane
# playback, see atrium/packaging/pi/VERIFIED.md) and installs it to
# /opt/rpimc-mpv. The system mpv and libmpv are never touched. A stamp of the
# commit and patch hash skips rebuilding an up-to-date install. About two
# minutes on a Pi 4 once the build dependencies are installed.
#
#   packaging/pi/mpv-build.sh [--force] [--dry-run]
#   packaging/pi/mpv-build.sh --stage DIR   # for a release: build as any user
#                                           # and put DIR/opt/rpimc-mpv, not /opt
set -euo pipefail

# Pinned: bump the tag and commit together, then re-verify on the Pi.
MPV_REPO=https://github.com/mpv-player/mpv.git
MPV_TAG=v0.40.0
MPV_COMMIT=e48ac7ce08462f5e33af6ef9deeac6fa87eef01e

PREFIX=${RPIMC_MPV_PREFIX:-/opt/rpimc-mpv}  # [player.hdr] mpv in config.toml
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PATCH="$HERE/mpv/overlay-hdr.patch"
SRC="$HOME/.cache/rpimc/mpv"
STAMP="$PREFIX/share/rpimc-mpv-build"

BUILD_DEPS=(
  git meson ninja-build pkg-config
  libavcodec-dev libavformat-dev libavfilter-dev libavutil-dev libswscale-dev libswresample-dev
  libplacebo-dev libass-dev liblua5.2-dev libzimg-dev liblcms2-dev libuchardet-dev
  libbluray-dev libdvdnav-dev
  libdrm-dev libgbm-dev libegl-dev libgles-dev libdisplay-info-dev
  libpipewire-0.3-dev libasound2-dev
)

# Lua stays on: a Lua-less mpv rejects --no-osc at start.
MESON_OPTS=(
  --prefix="$PREFIX" --buildtype=release
  -Dlibmpv=false -Dcplayer=true
  -Dgl=enabled -Degl=enabled -Ddrm=enabled -Dgbm=enabled -Degl-drm=enabled
  -Dlua=enabled -Dpipewire=enabled -Dalsa=enabled
  -Dx11=disabled -Dwayland=disabled -Dvulkan=disabled -Djavascript=disabled
  -Dlibarchive=disabled -Dcdda=disabled -Ddvdnav=enabled -Dlibbluray=enabled
  -Dvaapi=disabled -Dvdpau=disabled -Dcuda-hwaccel=disabled -Dcuda-interop=disabled
)

FORCE=0
DRY_RUN=0
STAGE=
while (($#)); do
  arg=$1
  shift
  case "$arg" in
    --stage) STAGE=${1:?--stage needs a folder}; shift ;;
    --force) FORCE=1 ;;
    --dry-run) DRY_RUN=1 ;;
    -h|--help) sed -n '2,18p' "$0"; exit 0 ;;
    *) echo "mpv-build.sh: unknown argument '$arg'" >&2; exit 2 ;;
  esac
done

log() {
  printf '== %s\n' "$*"
}

run() {
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '+ %s\n' "$*"
  else
    "$@"
  fi
}

# Root only builds a release, in CI's container, where there is no sudo.
as_root() {
  if [[ "$(id -u)" -eq 0 ]]; then "$@"; else sudo "$@"; fi
}

if [[ "$(id -u)" -eq 0 && -z "$STAGE" ]]; then
  echo "mpv-build.sh: run as the user rpimc runs as, not root" >&2
  exit 2
fi
if [[ ! -f "$PATCH" ]]; then
  echo "mpv-build.sh: missing $PATCH" >&2
  exit 1
fi

WANT="$MPV_COMMIT $(sha256sum "$PATCH" | cut -d' ' -f1)"
if [[ "$FORCE" -eq 0 && -z "$STAGE" && -x "$PREFIX/bin/mpv" && -f "$STAMP" && "$(cat "$STAMP")" == "$WANT" ]]; then
  log "HDR mpv up to date: $PREFIX/bin/mpv ($MPV_TAG + overlay-hdr.patch)"
  exit 0
fi

log "build dependencies"
run as_root apt-get install -y "${BUILD_DEPS[@]}"

log "mpv $MPV_TAG source -> $SRC"
if [[ ! -d "$SRC/.git" ]]; then
  run mkdir -p "$(dirname "$SRC")"
  # A deploy right after boot can beat the network (seen on a Pi 5): retry.
  for attempt in 1 2 3; do
    if run git clone --quiet --depth 1 --branch "$MPV_TAG" "$MPV_REPO" "$SRC"; then
      break
    fi
    rm -rf "$SRC"
    if [[ "$attempt" -eq 3 ]]; then
      echo "mpv-build.sh: could not clone $MPV_REPO" >&2
      exit 1
    fi
    sleep 10
  done
fi
if [[ "$DRY_RUN" -eq 0 ]]; then
  # Reset to the pinned release (dropping a previous patch), keep build/.
  git -C "$SRC" checkout --quiet --force "$MPV_TAG"
  git -C "$SRC" clean --quiet -fdx -e build
  HEAD_COMMIT="$(git -C "$SRC" rev-parse HEAD)"
  if [[ "$HEAD_COMMIT" != "$MPV_COMMIT" ]]; then
    echo "mpv-build.sh: $MPV_TAG resolves to $HEAD_COMMIT, expected $MPV_COMMIT" >&2
    exit 1
  fi
fi
run git -C "$SRC" apply "$PATCH"

log "configure (DRM/GBM/EGL only, prefix $PREFIX)"
if [[ -d "$SRC/build" ]]; then
  run meson setup --reconfigure "$SRC/build" "$SRC" "${MESON_OPTS[@]}"
else
  run meson setup "$SRC/build" "$SRC" "${MESON_OPTS[@]}"
fi

# About one compile job per 1.5 GB keeps small boards out of swap.
MEM_MB="$(awk '/MemTotal/{print int($2 / 1024)}' /proc/meminfo)"
JOBS=$(( MEM_MB / 1536 ))
(( JOBS < 1 )) && JOBS=1
(( JOBS > $(nproc) )) && JOBS=$(nproc)
log "build (-j$JOBS)"
run nice -n 10 ninja -C "$SRC/build" -j "$JOBS"

if [[ -n "$STAGE" ]]; then
  log "stage -> $STAGE$PREFIX"
  DESTDIR="$STAGE" meson install -C "$SRC/build" --quiet
  mkdir -p "$STAGE$(dirname "$STAMP")"
  printf '%s\n' "$WANT" > "$STAGE$STAMP"
  log "done"
  exit 0
fi
log "install -> $PREFIX"
run sudo meson install -C "$SRC/build" --quiet
if [[ "$DRY_RUN" -eq 1 ]]; then
  exit 0
fi
sudo mkdir -p "$(dirname "$STAMP")"
printf '%s\n' "$WANT" | sudo tee "$STAMP" >/dev/null
echo "   $("$PREFIX/bin/mpv" --version | head -1)"
log "done"
