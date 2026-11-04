#!/usr/bin/env bash
# Advertise this machine's NFS exports over zeroconf (DNS-SD), one
# `_nfs._tcp` service per export with a `path=` TXT record, the convention
# macOS Finder and Kodi follow. rpimc finds NFS exports without this (it asks
# any server that advertises SMB for its exports), but with it NFS-only
# servers are found too.
#
# Run as root on the file server; re-run after changing exports:
#   sudo packaging/server/advertise-nfs.sh                 # every export
#   sudo packaging/server/advertise-nfs.sh /mnt/raid6/movies /mnt/raid6/tv
#
# Writes /etc/avahi/services/rpimc-nfs-*.service; avahi-daemon picks them up.
set -euo pipefail

if [[ $(id -u) -ne 0 ]]; then
  echo "advertise-nfs.sh: run as root (it writes /etc/avahi/services)" >&2
  exit 2
fi
dir=/etc/avahi/services

if (($#)); then
  exports=("$@")
else
  mapfile -t exports < <(showmount -e --no-headers localhost | awk '{print $1}')
fi

rm -f "$dir"/rpimc-nfs-*.service
for path in "${exports[@]}"; do
  [[ $path == /* ]] || { echo "skipping $path: not an absolute path" >&2; continue; }
  name=${path%/}
  name=${name##*/}
  slug=$(tr -c 'A-Za-z0-9\n' '-' <<<"$name" | tr 'A-Z' 'a-z')
  cat > "$dir/rpimc-nfs-$slug.service" <<EOF
<?xml version="1.0" standalone='no'?>
<!DOCTYPE service-group SYSTEM "avahi-service.dtd">
<!-- Written by rpimc packaging/server/advertise-nfs.sh -->
<service-group>
  <name replace-wildcards="yes">$name on %h</name>
  <service>
    <type>_nfs._tcp</type>
    <port>2049</port>
    <txt-record>path=$path</txt-record>
  </service>
</service-group>
EOF
  echo "advertising $path"
done
