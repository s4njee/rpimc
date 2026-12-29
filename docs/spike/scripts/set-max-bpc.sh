#!/usr/bin/env bash
# Raise an HDMI connector's "max bpc" so HDR goes out at 12-bit. mpv never
# sets it, and after a reboot it is 8. Needs the display free (nothing holding
# DRM master); the value persists into the next modeset, which mpv makes.
#
#   scripts/set-max-bpc.sh [connector] [bpc]     # default HDMI-A-1 12
set -euo pipefail
connector=${1:-HDMI-A-1}
bpc=${2:-12}
id=$(modetest -M vc4 -c | awk -v c="$connector" '$4 == c { print $1 }')
if [[ -z $id ]]; then
  echo "set-max-bpc: no connector $connector" >&2
  exit 1
fi
modetest -M vc4 -w "$id:max bpc:$bpc" >/dev/null
modetest -M vc4 -c | awk -v id="$id" '$1 == id { on = 1 } on && /max bpc/ { getline; getline; getline; print "max bpc " $2; exit }'
