#!/usr/bin/env bash
# Build and test the web UI into web/dist.
#
# Uses the local Node when it runs. Otherwise it builds on the Pi at $PI
# (which needs Node 24) and copies dist/ and the lockfile back.
#
#   tools/web-build.sh            # npm ci, test, build
#   tools/web-build.sh add <npm install args>   # add packages, update the lockfile
set -euo pipefail
cd "$(dirname "$0")/../web"

remote_dir=${PI_BUILD_DIR:-rpimc-build/web}

if [[ ${1:-} == add ]]; then
  shift
  npm_cmd="npm install --no-fund --no-audit $*"
else
  npm_cmd="npm ci --no-fund --no-audit && npm test && npm run build"
fi

if node --version >/dev/null 2>&1; then
  eval "$npm_cmd"
  exit
fi

host=${PI:?no usable local Node: install Node 24, or set PI to a Pi that has it}
echo "local node is unusable; building on $host" >&2
ssh "$host" "mkdir -p $remote_dir"
rsync -az --delete --exclude node_modules --exclude dist ./ "$host:$remote_dir/"
ssh "$host" "cd $remote_dir && $npm_cmd"
rsync -az "$host:$remote_dir/package.json" "$host:$remote_dir/package-lock.json" ./
if ssh "$host" "test -d $remote_dir/dist"; then
  rsync -az --delete "$host:$remote_dir/dist/" dist/
fi
