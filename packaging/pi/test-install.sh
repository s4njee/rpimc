#!/usr/bin/env bash
# Test install.sh without a Pi and without root: everything goes into a
# scratch folder, and the commands that would change the system are stand-ins.
# Runs on any Linux: packaging/pi/test-install.sh
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT

fail() { echo "FAIL: $*" >&2; echo "--- last output"; cat "$t/out" >&2; exit 1; }
has() { grep -qF -- "$1" "$t/out" || fail "expected in the output: $1"; }
lacks() { ! grep -qF -- "$1" "$t/out" || fail "not expected in the output: $1"; }
ok() { echo "ok: $*"; }

# ---- stand-ins

mkdir -p "$t/bin" "$t/state"
stub() { printf '#!/usr/bin/env bash\nstate=%q\n%s\n' "$t/state" "$2" > "$t/bin/$1"; chmod +x "$t/bin/$1"; }
stub sudo 'exec "$@"'
stub visudo 'grep -q "NOPASSWD: /usr/local/libexec/rpimc-mount$" "${@: -1}"'
stub uname 'echo aarch64'
stub usermod 'echo "$2" | tr , "\n" >> "$state/groups"'
stub loginctl 'mkdir -p "$RPIMC_TEST_ROOT/var/lib/systemd/linger"; touch "$RPIMC_TEST_ROOT/var/lib/systemd/linger/$2"'
stub dpkg-query 'grep -qx "${@: -1}" "$state/packages" 2>/dev/null && echo "install ok installed"'
stub apt-get 'for a in "$@"; do case $a in -*|update|install) ;; *) echo "$a" >> "$state/packages" ;; esac; done'
stub id 'if [[ $1 == -nG ]]; then echo "users $(tr "\n" " " < "$state/groups")"; else exec /usr/bin/id "$@"; fi'
stub install 'args=(); while (($#)); do case $1 in -o|-g) shift ;; *) args+=("$1") ;; esac; shift; done; exec /usr/bin/install "${args[@]}"'
stub systemctl '
echo "$*" >> "$state/systemctl"
unit=${@: -1}
case $1 in
  is-enabled) [[ -e $state/enabled-$unit ]] ;;
  is-active) [[ -e $state/active-$unit ]] ;;
  enable) touch "$state/enabled-$unit" ;;
  disable) rm -f "$state/enabled-$unit" "$state/active-$unit" ;;
esac'
# Serves $state/www for any release address, and records which was asked for.
stub curl 'out= url=
while (($#)); do case $1 in -o) out=$2; shift ;; --retry) shift ;; -*) ;; *) url=$1 ;; esac; shift; done
echo "$url" >> "$state/urls"
cp "$state/www/${url##*/}" "$out"'
touch "$t/state/groups" "$t/state/packages"

export PATH="$t/bin:$PATH" HOME="$t/home" RPIMC_TEST_ROOT="$t/root"
mkdir -p "$HOME" "$t/root/boot/firmware" "$t/root/etc"
printf 'arm_64bit=1\ndtoverlay=vc4-kms-v3d\n' > "$t/root/boot/firmware/config.txt"
echo 'VERSION_CODENAME=trixie' > "$t/root/etc/os-release"

# release DIR VERSION: an unpacked release as tools/package.sh lays it out.
release() {
  mkdir -p "$1/bin" "$1/web" "$1/packaging" "$1/mpv/bin" "$1/mpv/share"
  printf '#!/bin/sh\necho rpimc %s\n' "$2" > "$1/bin/rpimc"
  printf '#!/bin/sh\necho mount %s\n' "$2" > "$1/bin/rpimc-mount"
  printf '#!/bin/sh\necho mpv\n' > "$1/mpv/bin/mpv"
  chmod +x "$1"/bin/* "$1/mpv/bin/mpv"
  echo "built $2" > "$1/mpv/share/rpimc-mpv-build"
  echo "ui $2" > "$1/web/index.html"
  echo "$2" > "$1/VERSION"
  cp -R "$here" "$1/packaging/pi"
}
run() { local script=$1; shift; bash "$script" "$@" > "$t/out" 2>&1; }

app=$t/root/opt/rpimc
settings=$HOME/.config/rpimc/config.toml
service=$t/root/etc/systemd/system/rpimc.service
everything() { (cd "$t" && find root home state -type f ! -name systemctl -exec sha256sum {} + | sort); }

# ---- a fresh Pi

release "$t/v1" 0.1.0
first=$t/v1/packaging/pi/install.sh
before=$(everything)
run "$first" --dry-run || fail "dry run"
has "would install rpimc 0.1.0"
has "(dry run)"
[[ $(everything) == "$before" ]] || fail "the dry run changed something"
ok "a dry run changes nothing"

run "$first" || fail "first install"
has "reboot to finish"
[[ $("$app/bin/rpimc") == "rpimc 0.1.0" ]] || fail "program not installed"
[[ ! -e $app/mpv && -x $t/root/opt/rpimc-mpv/bin/mpv ]] || fail "HDR player in the wrong place"
grep -q '^dtoverlay=vc4-kms-v3d,cma-512$' "$t/root/boot/firmware/config.txt" || fail "CMA not raised"
grep -q '^ExecStart=/opt/rpimc/bin/rpimc serve$' "$service" || fail "service does not run /opt/rpimc"
! grep -q '@' <(grep -v '^#' "$service") || fail "service has unfilled placeholders"
grep -q '^# listen = ' "$settings" || fail "a default install is open to the network"
[[ -e $t/state/enabled-rpimc.service ]] || fail "service not enabled"
[[ $(stat -c %a "$t/root/etc/sudoers.d/rpimc-mount") == 440 ]] || fail "sudoers rule is writable"
ok "a fresh install"

before=$(everything)
run "$first" || fail "second install"
has "nothing to change"
[[ $(everything) == "$before" ]] || fail "the second run changed something"
ok "a second run changes nothing"

# ---- an update

touch "$t/state/active-rpimc.service"
echo '# mine' >> "$settings"
release "$t/v2" 0.2.0
run "$t/v2/packaging/pi/install.sh" || fail "update"
has "install rpimc 0.2.0"
has "restart rpimc.service"
[[ $(cat "$app/web/index.html") == "ui 0.2.0" ]] || fail "UI not updated"
grep -q '^# mine$' "$settings" || fail "settings were overwritten"
[[ ! -e $app.old && ! -e $app.new ]] || fail "leftover folders"
ok "an update replaces the program, keeps the settings and restarts"

echo "web_dir = \"$HOME/rpimc/web\"" >> "$settings"
run "$t/v2/packaging/pi/install.sh" --files-only || fail "files only"
has "drop the old web_dir"
! grep -q '^web_dir' "$settings" || fail "old web_dir still in force"
lacks "packages"
ok "--files-only, and the pre-0.1 web_dir is dropped"

# ---- a download

mkdir -p "$t/state/www" "$t/pack" "$t/alone"
release "$t/pack/rpimc" 0.3.0
tar -czf "$t/state/www/rpimc-aarch64.tar.gz" -C "$t/pack" rpimc
(cd "$t/state/www" && sha256sum rpimc-aarch64.tar.gz > SHA256SUMS)
cp "$here/install.sh" "$t/alone/"
run "$t/alone/install.sh" || fail "download"
grep -q 'releases/latest/download/rpimc-aarch64.tar.gz$' "$t/state/urls" || fail "wrong address"
[[ $("$app/bin/rpimc") == "rpimc 0.3.0" ]] || fail "download not installed"
run "$t/alone/install.sh" --version v0.3.0 --dry-run || fail "a chosen version"
grep -q 'releases/download/v0.3.0/rpimc-aarch64.tar.gz$' "$t/state/urls" || fail "wrong version address"
has "nothing to change"
ok "the script alone downloads a release"

echo tampered >> "$t/state/www/rpimc-aarch64.tar.gz"
before=$(everything)
! run "$t/alone/install.sh" || fail "a damaged download was installed"
has "checksum is wrong"
[[ $(everything | grep -v state/urls) == "$(grep -v state/urls <<<"$before")" ]] || fail "a refused download changed something"
ok "a damaged download is refused"

# ---- an HDR player this system can't run

printf '#!/bin/sh\nexit 127\n' > "$t/v2/mpv/bin/mpv"
echo "built elsewhere" > "$t/v2/mpv/share/rpimc-mpv-build"
printf '#!/bin/sh\n[ "$1" = --dry-run ] && echo "plan" || touch %q\n' "$t/state/built-here" > "$t/v2/packaging/pi/mpv-build.sh"
run "$t/v2/packaging/pi/install.sh" || fail "fallback build"
[[ -e $t/state/built-here ]] || fail "did not fall back to building"
ok "a supplied HDR player that does not run is built instead"

# ---- the wrong system, and --lan

echo 'VERSION_CODENAME=bookworm' > "$t/root/etc/os-release"
! run "$first" || fail "installed on bookworm"
has "needs Raspberry Pi OS Trixie"
echo 'VERSION_CODENAME=trixie' > "$t/root/etc/os-release"
ok "another OS release is refused"

# ---- uninstall

run "$first" --uninstall || fail "uninstall"
for gone in "$app" "$t/root/opt/rpimc-mpv" "$service" "$t/root/etc/sudoers.d/rpimc-mount" "$t/root/usr/local/libexec/rpimc-mount"; do
  [[ ! -e $gone ]] || fail "$gone is still there"
done
[[ -f $settings ]] || fail "uninstall removed the settings"
run "$first" --uninstall --purge || fail "purge"
[[ ! -e $HOME/.config/rpimc ]] || fail "purge kept the settings"
run "$first" --uninstall || fail "uninstall twice"
has "nothing to remove"
ok "uninstall keeps the settings, --purge does not"

run "$first" --lan --no-mpv --no-service || fail "--lan"
grep -q '^listen = "0.0.0.0:8787"$' "$settings" || fail "--lan did not open the port"
[[ ! -e $service && ! -e $t/root/opt/rpimc-mpv ]] || fail "--no-service or --no-mpv ignored"
ok "--lan, --no-mpv, --no-service"

echo "install.sh: all passed"
