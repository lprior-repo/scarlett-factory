#!/usr/bin/env bash
set -euo pipefail
CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
umask 077
usage='Usage: land-rescued.sh <head> [<base>]'
(( $# == 1 || $# == 2 )) || { echo "$usage" >&2; exit 2; }
head=${1:?head is required}
base=${2:-origin/main}
remote=${LAND_REMOTE:-origin}
pushed_ref=${LAND_PUSH_REF:-refs/heads/main}
head_sha=$(git rev-parse --verify --quiet "$head^{commit}") ||
  { echo "unknown head: $head" >&2; exit 2; }
base_sha=$(git rev-parse --verify --quiet "$base^{commit}") ||
  { echo "unknown base: $base" >&2; exit 2; }
git merge-base --is-ancestor "$base_sha" "$head_sha" ||
  { echo "rescued head $head does not contain base $base" >&2; exit 1; }
git merge-base --is-ancestor "$head_sha" "$base_sha" &&
  { echo "rescued head $head is already at base $base" >&2; exit 1; }
bash scripts/release-gate-rescued.sh "$head_sha" "$base_sha"
[[ "$(git rev-parse HEAD)" == "$head_sha" ]] || { echo "checkout moved after gate" >&2; exit 1; }
if [[ "${LAND_DRY_RUN:-0}" == 1 ]]; then
  echo "rescued landing dry run: would push $head_sha to $remote $pushed_ref (base $base_sha)"
  exit 0
fi
git push --force-with-lease="$pushed_ref:$base_sha" "$remote" "$head_sha:$pushed_ref"
echo "rescued landing pushed $head_sha to $remote $pushed_ref"
