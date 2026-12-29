#!/usr/bin/env bash
# Assemble what gets installed on a Pi, from binaries and a UI already built.
#
#   tools/package.sh OUT [MPV]
#
# OUT is replaced with bin/, web/, packaging/, licences and VERSION; MPV, a
# folder holding a built HDR player (mpv-build.sh --stage), becomes OUT/mpv.
# The release workflow and tools/deploy.sh both install from this.
set -euo pipefail
cd "$(dirname "$0")/.."

out=${1:?usage: tools/package.sh OUT [MPV]}
mpv=${2:-}
built=target/aarch64-unknown-linux-gnu/release

for f in "$built/rpimc" "$built/rpimc-mount" web/dist/index.html; do
  [[ -e $f ]] || { echo "package.sh: $f is missing: run cargo pi and tools/web-build.sh first" >&2; exit 1; }
done
# Only ever replace a folder this script made.
if [[ -e $out && ! -f $out/VERSION ]]; then
  echo "package.sh: $out exists and is not a package" >&2
  exit 1
fi

rm -rf "$out"
mkdir -p "$out/bin" "$out/packaging"
install -m 0755 "$built/rpimc" "$built/rpimc-mount" "$out/bin/"
cp -R web/dist "$out/web"
cp -R packaging/pi "$out/packaging/pi"
cp LICENSE NOTICE.md "$out/"
[[ -f THIRD-PARTY-LICENSES.txt ]] && cp THIRD-PARTY-LICENSES.txt "$out/"
[[ -n $mpv ]] && cp -R "$mpv" "$out/mpv"
sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1 > "$out/VERSION"
echo "packaged rpimc $(cat "$out/VERSION") in $out"
