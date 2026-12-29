#!/usr/bin/env bash
# Print one version's section of CHANGELOG.md: tools/changelog.sh 0.1.0
# Fails if there is none, or if it is still marked unreleased.
set -euo pipefail
version=${1:?usage: tools/changelog.sh VERSION}
file="$(dirname "$0")/../CHANGELOG.md"
heading=$(grep -F "## $version " "$file" || true)
if [[ -z $heading ]]; then
  echo "changelog.sh: CHANGELOG.md has no section for $version" >&2
  exit 1
fi
if [[ $heading == *unreleased* ]]; then
  echo "changelog.sh: give $version its date in CHANGELOG.md first" >&2
  exit 1
fi
awk -v heading="$heading" '$0 == heading {on = 1; next} /^## / {on = 0} on' "$file"
