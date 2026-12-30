#!/usr/bin/env bash
# Keep the last few installed versions of rpimc, and go back to one. Runs ON
# the Pi as the user rpimc runs as, from ~/rpimc/versions.sh, where
# tools/deploy.sh puts it. It depends on nothing that it replaces.
#
#   ~/rpimc/versions.sh save                         # done by every deploy
#   ~/rpimc/versions.sh list
#   ~/rpimc/versions.sh restore [NAME] [--library]   # default: the newest
#
# A version is ~/rpimc/versions/NAME: bin, web, packaging, config.toml and a
# library archive. Provider keys are never copied. Restoring saves the current
# version first, so a second restore undoes the first. It keeps today's
# library if the older rpimc can read it, and otherwise returns to the library
# saved with that version; --library always does.
set -euo pipefail

home=$HOME/rpimc
store=$home/versions
config=${XDG_CONFIG_HOME:-$HOME/.config}/rpimc/config.toml
keep=5
# Read by EXIT traps, which outlive the functions that set them.
tmp=
active=0
current=
broken_ok=0

die() { printf 'versions.sh: %s\n' "$*" >&2; exit 1; }
saved() {
  [[ -d $store ]] || return 0
  find "$store" -mindepth 1 -maxdepth 1 -type d -name '2*' | sort
}

# No library yet is fine; one that can't be read is not.
export_library() {
  local db=${XDG_DATA_HOME:-$HOME/.local/share}/rpimc/library.db
  if [[ ! -e $db ]] && ! grep -Eqs '^[[:space:]]*db[[:space:]]*=' "$config"; then
    return 0
  fi
  "$home/bin/rpimc" backup export "$1/library.tar.gz" >/dev/null && return 0
  [[ $broken_ok == 1 ]] || die "could not save the library; nothing was changed"
  # Going back from a version that doesn't run at all: rpimc is stopped, so
  # its files can be copied as they are.
  echo "this version can't export its library; keeping a copy of the files"
  mkdir "$1/library-files"
  [[ ! -e $db ]] || cp -p "$db"* "$1/library-files/"
}

save() {
  [[ -x $home/bin/rpimc ]] || { echo "no installed version to save"; return 0; }
  mkdir -p "$store"
  local name
  tmp=$(mktemp -d "$store/.saving.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT
  for part in bin web packaging; do
    [[ ! -d $home/$part ]] || cp -a "$home/$part" "$tmp/"
  done
  [[ ! -f $config ]] || cp -p "$config" "$tmp/config.toml"
  export_library "$tmp"
  name=$(date +%Y%m%d-%H%M%S)
  while [[ -e $store/$name ]]; do sleep 1; name=$(date +%Y%m%d-%H%M%S); done
  chmod 700 "$tmp"
  mv "$tmp" "$store/$name"
  trap - EXIT
  current=$name
  echo "saved the installed version as $name"
}

prune() {
  local old
  saved | head -n "-$keep" | while IFS= read -r old; do rm -rf "$old"; done
}

restore() {
  local name= library=0 from part arg
  for arg in "$@"; do
    case $arg in
      --library) library=1 ;;
      -*) die "unknown option $arg" ;;
      *) name=$arg ;;
    esac
  done
  [[ $name != */* ]] || die "give a name from versions.sh list"
  [[ -n $name ]] || name=$(basename "$(saved | tail -n 1)")
  from=$store/$name
  [[ -n $name && -x $from/bin/rpimc ]] || die "no saved version ${name:-yet}"

  if systemctl is-active --quiet rpimc.service; then
    active=1
    sudo systemctl stop rpimc.service
  fi
  # Whatever fails from here, the Pi gets its menu back.
  trap '[[ $active == 0 ]] || sudo systemctl start rpimc.service' EXIT
  broken_ok=1
  ( save ) || exit 1
  current=$(basename "$(saved | tail -n 1)")

  # Copy first: running out of space must not leave half a version.
  for part in bin web packaging; do
    [[ -d $from/$part ]] || continue
    rm -rf "$home/.$part.new"
    cp -a "$from/$part" "$home/.$part.new"
  done

  # Each import checks the archive first and leaves the library alone when
  # this rpimc can't use it.
  if [[ $library == 0 && -f $store/$current/library.tar.gz ]] &&
    "$from/bin/rpimc" backup import "$store/$current/library.tar.gz" >/dev/null 2>&1; then
    # Import rewrites the settings without their comments.
    [[ ! -f $store/$current/config.toml ]] || cp -p "$store/$current/config.toml" "$config"
    echo "kept the current library and settings"
  elif [[ -f $from/library.tar.gz ]]; then
    # First, because the old rpimc has to read the settings to import.
    [[ ! -f $from/config.toml ]] || cp -p "$from/config.toml" "$config"
    if ! "$from/bin/rpimc" backup import "$from/library.tar.gz" >/dev/null; then
      [[ ! -f $store/$current/config.toml ]] || cp -p "$store/$current/config.toml" "$config"
      die "could not restore the library saved with $name"
    fi
    # Again, because import drops the comments.
    [[ ! -f $from/config.toml ]] || cp -p "$from/config.toml" "$config"
    echo "returned to the library and settings saved with $name"
  fi

  for part in bin web packaging; do
    [[ -d $home/.$part.new ]] || continue
    rm -rf "$home/.$part.old"
    [[ ! -d $home/$part ]] || mv "$home/$part" "$home/.$part.old"
    mv "$home/.$part.new" "$home/$part"
    rm -rf "$home/.$part.old"
  done
  echo "restored $name; the version before it is saved as $current"
  local helper=/usr/local/libexec/rpimc-mount
  if [[ -f $helper ]] && ! cmp -s "$home/bin/rpimc-mount" "$helper"; then
    echo "run ~/rpimc/packaging/pi/install.sh --no-mpv to restore the share mount helper too"
  fi
}

case ${1:-} in
  save) save; prune ;;
  list) saved | sed 's|.*/||' ;;
  restore) shift; restore "$@" ;;
  *) sed -n '2,16p' "$0" >&2; exit 2 ;;
esac
