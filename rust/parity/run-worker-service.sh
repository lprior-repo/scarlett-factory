#!/usr/bin/env bash
set -euo pipefail

usage() {
  printf 'usage: %s <node-bin> <native-merge-bin> <native-feeder-bin> <worker-service-parity-bin>\n' "$0" >&2
  exit 2
}
(( $# == 4 )) || usage
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
node=$(realpath "$1")
merge_bin=$(realpath "$2")
feeder_bin=$(realpath "$3")
harness_bin=$(realpath "$4")
for executable in "$node" "$merge_bin" "$feeder_bin" "$harness_bin"; do
  [[ -x $executable ]] || { printf 'Not executable: %s\n' "$executable" >&2; exit 2; }
done
command -v bwrap >/dev/null || { echo 'bwrap is required' >&2; exit 2; }
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/scarlett-worker-service.XXXXXX")
trap 'rm -rf "$lab"' EXIT
mkdir -p "$lab/source" "$lab/homes" "$lab/work"
# The TypeScript workers were removed in the Rust cutover; stage them from the last commit that had them.
oracle_rev=${PARITY_ORACLE_REV:-049d691^}
stage_oracle() {
  local path=$1 optional=${2:-}
  if [[ -f $root/$path ]]; then
    install -D "$root/$path" "$lab/source/$path"
  elif git -C "$root" cat-file -e "$oracle_rev:$path" 2>/dev/null; then
    mkdir -p "$(dirname -- "$lab/source/$path")"
    git -C "$root" show "$oracle_rev:$path" > "$lab/source/$path"
  elif [[ -z $optional ]]; then
    printf 'Missing oracle source %s in the checkout and at %s\n' "$path" "$oracle_rev" >&2
    exit 2
  fi
}
stage_oracle scripts/velvet-merge.ts
stage_oracle scripts/velvet-factory.ts
stage_oracle src/mastra/work-models.ts optional
stage_oracle scripts/review-approval/eligibility.ts
printf 'merge source sha256=%s\n' "$(sha256sum "$lab/source/scripts/velvet-merge.ts" | cut -d' ' -f1)"
printf 'feeder source sha256=%s\n' "$(sha256sum "$lab/source/scripts/velvet-factory.ts" | cut -d' ' -f1)"
printf 'merge binary sha256=%s\n' "$(sha256sum "$merge_bin" | cut -d' ' -f1)"
printf 'feeder binary sha256=%s\n' "$(sha256sum "$feeder_bin" | cut -d' ' -f1)"

run_case() {
  local mode=$1 flavor=$2 binary=$3 home=$4
  local -a runtime=()
  if [[ $flavor == typescript ]]; then
    runtime+=(--ro-bind "$node" /runtime/node)
  else
    runtime+=(--ro-bind "$binary" /runtime/worker)
    install -m 000 /dev/null "$lab/no-node"
    for path in /usr/bin/node /usr/bin/nodejs; do
      if [[ -x $path ]]; then runtime+=(--ro-bind "$lab/no-node" "$path"); fi
    done
  fi
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
    --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 \
    --dev /dev --proc /proc --bind "$home/tmp" /tmp --dir /lab --dir /runtime \
    --ro-bind "$lab/source" /lab/source \
    --ro-bind "$harness_bin" /lab/worker-service-parity \
    --bind "$home" /lab/home --bind "$lab/work" /lab/work \
    "${runtime[@]}" --chdir /lab/home \
    --setenv PATH /usr/bin:/bin --setenv HOME /lab/home \
    --setenv LC_ALL C --setenv GIT_CONFIG_NOSYSTEM 1 --setenv GIT_CONFIG_GLOBAL /dev/null \
    --setenv GIT_ALLOW_PROTOCOL file --setenv GIT_AUTHOR_NAME 'Parity Fixture' \
    --setenv GIT_AUTHOR_EMAIL fixture@example.test --setenv GIT_COMMITTER_NAME 'Parity Fixture' \
    --setenv GIT_COMMITTER_EMAIL fixture@example.test --setenv GIT_AUTHOR_DATE 2025-01-01T00:00:00Z \
    --setenv GIT_COMMITTER_DATE 2025-01-01T00:00:00Z --setenv RUST_BACKTRACE 0 \
    --setenv PARITY_FLAVOR "$flavor" --setenv PARITY_MODE "$mode" \
    -- /usr/bin/bash -euc '
      if [[ "$PARITY_FLAVOR" == native ]]; then
        test ! -x /runtime/node
        ! command -v node >/dev/null 2>&1
        ! command -v nodejs >/dev/null 2>&1
      fi
      exec /lab/worker-service-parity "$PARITY_MODE" "$PARITY_FLAVOR"
    '
}

for mode in merge merge-default merge-active merge-group-active feeder feeder-default; do
  for flavor in typescript native; do
    if [[ $mode == feeder* ]]; then binary=$feeder_bin; else binary=$merge_bin; fi
    home="$lab/homes/$mode-$flavor"
    mkdir -p "$home/tmp"
    if [[ $flavor == typescript ]]; then
      run_case "$mode" "$flavor" "$node" "$home"
    else
      run_case "$mode" "$flavor" "$binary" "$home"
    fi
  done
done
cmp "$lab/homes/merge-active-typescript/active-gate.json" "$lab/homes/merge-active-native/active-gate.json"
cmp "$lab/homes/merge-group-active-typescript/active-gate.json" "$lab/homes/merge-group-active-native/active-gate.json"