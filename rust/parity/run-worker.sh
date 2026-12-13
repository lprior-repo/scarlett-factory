#!/usr/bin/env bash
set -euo pipefail

usage() {
  printf 'usage: %s <merge|feeder> <node-bin> <native-rust-anything-bin> <rust-replay-driver> [rust-worker-bin]\n' "$0" >&2
  exit 2
}
(( $# == 4 || $# == 5 )) || usage
worker=$1
case "$worker" in
  merge) entry=velvet-merge ;;
  feeder) entry=velvet-factory ;;
  *) usage ;;
esac
node=$(realpath "$2")
recorder=$(realpath "$3")
driver=$(realpath "$4")
candidate=
if (($# == 5)); then candidate=$(realpath "$5"); fi
for executable in "$node" "$recorder" "$driver" ${candidate:+"$candidate"}; do
  test -x "$executable" || { printf 'Not executable: %s\n' "$executable" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi

root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
lab=$(mktemp -d "${TMPDIR:-/tmp}/scarlett-$worker-parity.XXXXXX")
trap 'rm -rf -- "$lab"' EXIT
recording="$lab/recording"
mkdir -p "$recording" "$lab/tmp/home" "$lab/source"
source "$root/rust/parity/worker-source.sh"
stage_worker_source "scripts/$entry.ts"
if [[ $worker == merge ]]; then
  stage_worker_source scripts/review-approval/eligibility.ts
else
  stage_worker_source src/mastra/work-models.ts optional
fi
inputs="rust/parity/$worker-worker-inputs.jsonl"
install -D "$root/$inputs" "$lab/source/$inputs"
bubblewrap=(
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv
  --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64
  --dev /dev --proc /proc --bind "$lab/tmp" /tmp
  --ro-bind "$recorder" /runtime/rust-anything --ro-bind "$driver" /runtime/driver
  --bind "$recording" /lab/recording --chdir /lab/recording
  --setenv PATH /runtime:/usr/bin --setenv HOME /tmp/home
  --setenv SCARLETT_PARITY_LOCAL_GIT yes --setenv SCARLETT_PARITY_FEEDER yes
)
"${bubblewrap[@]}" --ro-bind "$node" /runtime/node --ro-bind "$lab/source" /lab/source \
  -- /usr/bin/bash -euc '
    rust-anything app record . --name "$2" \
      --inputs "/lab/source/rust/parity/$1-worker-inputs.jsonl" --normalize timestamps --timeout 10 \
      -- /runtime/driver --oracle /runtime/node "/lab/source/scripts/$2.ts"
    rust-anything app replay .
  ' bash "$worker" "$entry"

if [[ -n $candidate ]]; then
  install -m 000 /dev/null "$lab/no-node"
  for executable in /usr/bin/node /usr/bin/nodejs; do
    if [[ -x $executable ]]; then bubblewrap+=(--ro-bind "$lab/no-node" "$executable"); fi
  done
  "${bubblewrap[@]}" --ro-bind "$candidate" /runtime/worker-candidate -- /usr/bin/bash -euc '
    if [[ -x /runtime/node || -x /usr/bin/node || -x /usr/bin/nodejs ]]; then
      printf "Native worker replay must not expose Node.\n" >&2
      exit 2
    fi
    rust-anything app replay . --build "/runtime/driver /runtime/worker-candidate"
  '
fi

evidence=$(mktemp -d "${TARGET_REAPER_ARTIFACT_DIR:?missing scratch evidence directory}/$worker-parity.XXXXXX")
cp -a -- "$recording/rust/app-cases" "$evidence/app-cases"
printf '%s recordings: %s/app-cases\n' "$worker" "$evidence"
