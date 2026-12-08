#!/usr/bin/env bash
# Self-test for original-lab.sh scratch-directory guards.
# Every refusal must exit 2 and leave the target's contents untouched.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd -P)
script=$here/original-lab.sh
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

export XDG_CACHE_HOME=$tmp/cache
parent=$XDG_CACHE_HOME/scarlett-replay-labs
export SCARLETT_PARITY_DISPOSABLE_DB=yes
export DATABASE_URL=postgres://factory:factory@127.0.0.1:54347/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=test FACTORY_STATE_SECRET=test
export PGHOST=127.0.0.1 PGPORT=54347 PGUSER=factory PGPASSWORD=test
export SCARLETT_LAB_NODE_MODULES=$tmp/node_modules
mkdir -p "$SCARLETT_LAB_NODE_MODULES"

failures=0
expect_refused() {
  local name=$1 target=$2 rc=0
  bash "$script" "$target" /bin/true app replay . >/dev/null 2>&1 || rc=$?
  if ((rc != 2)); then
    echo "FAIL: $name: expected refusal (exit 2), got $rc"
    failures=$((failures + 1))
  else
    echo "ok: $name"
  fi
}

sentinel_dir() {
  local dir=$1
  mkdir -p "$dir/sub"
  echo keep >"$dir/sub/precious.txt"
}

expect_refused "filesystem root" /
expect_refused "HOME" "$HOME"
expect_refused "lab parent itself" "$parent"
expect_refused "nested below parent" "$parent/a/b"
expect_refused "repository root" "$here/../.."
expect_refused "ancestor of repository" "$(dirname "$here/../..")"
expect_refused "relative escape" "$parent/../../.."

unmarked=$parent/unmarked
sentinel_dir "$unmarked"
expect_refused "non-empty unmarked directory" "$unmarked"
if [[ ! -f $unmarked/sub/precious.txt ]]; then
  echo "FAIL: unmarked directory contents were deleted"
  failures=$((failures + 1))
fi

outside=$tmp/outside
sentinel_dir "$outside"
mkdir -p "$parent"
ln -s "$outside" "$parent/link"
expect_refused "symlink into an outside directory" "$parent/link"
if [[ ! -f $outside/sub/precious.txt ]]; then
  echo "FAIL: symlink target contents were deleted"
  failures=$((failures + 1))
fi

# Positive path: a fresh directory is created and marked; a stray file inside a
# marked directory is removed by the sync, which only ever touches marked directories.
lab=$parent/lab
bash "$script" "$lab" /bin/true app replay . >/dev/null
[[ -f $lab/.scarlett-replay-lab-marker ]] || {
  echo "FAIL: fresh directory was not marked"
  failures=$((failures + 1))
}
echo stray >"$lab/stray.txt"
bash "$script" "$lab" /bin/true app replay . >/dev/null
if [[ -e $lab/stray.txt ]]; then
  echo "FAIL: marked directory was not synced"
  failures=$((failures + 1))
else
  echo "ok: marked directory is synced"
fi

if ((failures > 0)); then
  echo "$failures failure(s)"
  exit 1
fi
echo "all original-lab guard checks passed"
