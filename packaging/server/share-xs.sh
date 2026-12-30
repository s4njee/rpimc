#!/usr/bin/env bash
# Share folders with rpimc through xsync, over SSH, and announce them by
# zeroconf. Run on the file server, as the user who can read the files:
#
#   packaging/server/share-xs.sh --key 'ssh-ed25519 AAAA... rpimc@neo' \
#       /mnt/raid6 /mnt/raid6/movies /mnt/raid6/tv /mnt/raid6/anime
#   packaging/server/share-xs.sh --remove
#
#   --key KEY   the Pi's ~/.ssh/rpimc_xs.pub (packaging/pi/install.sh makes it)
#   --xs PATH   xsync's xs, default ~/.local/bin/xs (where `xs deploy` puts it)
#   --port N    the SSH port to announce, default 22
#   --remove    undo everything this script did
#
# What it does; running it again replaces what the last run set up:
#   - ~/.local/libexec/rpimc-xs-gate, which serves the listed folders read-only
#   - one line in ~/.ssh/authorized_keys that ties the key to that program
#   - /etc/avahi/services/rpimc-xs.service (needs sudo), which announces the
#     folders, this user name and the port to the local network
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
die() { echo "share-xs.sh: $*" >&2; exit 2; }

key= xs=$HOME/.local/bin/xs port=22 remove=0 folders=()
while (($#)); do
  case $1 in
    --key|--xs|--port)
      [[ $# -ge 2 ]] || die "$1 needs a value"
      case $1 in --key) key=$2 ;; --xs) xs=$2 ;; --port) port=$2 ;; esac
      shift 2 ;;
    --remove) remove=1; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    /*) folders+=("${1%/}"); shift ;;
    *) die "unknown argument $1" ;;
  esac
done
[[ $(id -u) -ne 0 ]] || die "run as the user who can read the files, not root"

gate=$HOME/.local/libexec/rpimc-xs-gate
service=/etc/avahi/services/rpimc-xs.service
authorized=$HOME/.ssh/authorized_keys

if [[ $remove == 0 ]]; then
  ((${#folders[@]})) || die "name at least one folder"
  [[ $key =~ ^(ssh-ed25519|ecdsa-sha2-nistp256|ssh-rsa)\ [A-Za-z0-9+/=]+(\ [A-Za-z0-9@._-]+)?$ ]] ||
    die "--key needs the one line in the Pi's ~/.ssh/rpimc_xs.pub"
  [[ $port =~ ^[0-9]+$ ]] || die "--port needs a number"
  # The same rule rpimc has for paths (crates/shares/src/check.rs), so none of
  # them needs quoting below either.
  plain='^(/[A-Za-z0-9._][A-Za-z0-9._-]*)+$'
  for f in "${folders[@]}" "$xs"; do
    [[ $f =~ $plain && $f != *..* ]] || die "$f: only letters, digits, dot, dash and underscore work in a path"
  done
  for f in "${folders[@]}"; do
    [[ -d $f && -r $f ]] || die "$f is not a folder this user can read"
  done
  "$xs" mount --help 2>/dev/null | grep -q -- --serve-only ||
    die "$xs is missing or not xsync's xs; install it with \`xs deploy\` from an xsync checkout, or name it with --xs"
fi

# Drop the line an earlier run added, keeping the file's owner and mode.
if [[ -f $authorized ]] && grep -q 'rpimc-xs-gate' "$authorized"; then
  rest=$(grep -v 'rpimc-xs-gate' "$authorized" || true)
  cp -p "$authorized" "$authorized.rpimc-backup"
  printf '%s' "${rest:+$rest$'\n'}" > "$authorized"
fi

if [[ $remove == 1 ]]; then
  rm -f "$gate"
  sudo rm -f "$service"
  echo "rpimc can no longer read this machine through xs"
  exit 0
fi

install -D -m 0755 "$here/xs-gate" "$gate"
mkdir -p "$HOME/.ssh"
chmod 700 "$HOME/.ssh"
touch "$authorized"
chmod 600 "$authorized"
[[ -z $(tail -c1 "$authorized") ]] || echo >> "$authorized"
printf 'restrict,command="%s %s %s" %s\n' "$gate" "$xs" "${folders[*]}" "$key" >> "$authorized"

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
{
  cat <<XML
<?xml version="1.0" standalone='no'?>
<!DOCTYPE service-group SYSTEM "avahi-service.dtd">
<!-- Written by rpimc packaging/server/share-xs.sh -->
XML
  echo "<service-group>"
  echo "  <name replace-wildcards=\"yes\">rpimc xs on %h</name>"
  echo "  <service>"
  echo "    <type>_xsync-ssh._tcp</type>"
  echo "    <port>$port</port>"
  echo "    <txt-record>user=$(id -un)</txt-record>"
  for f in "${folders[@]}"; do echo "    <txt-record>path=$f</txt-record>"; done
  echo "  </service>"
  echo "</service-group>"
} > "$tmp"
sudo install -o root -g root -m 0644 "$tmp" "$service"
printf 'sharing %s\n' "${folders[@]}"
