#!/usr/bin/env bash
set -Eeuo pipefail
export GIT_NO_LAZY_FETCH=1 GIT_NO_REPLACE_OBJECTS=1

usage() {
  printf 'Usage: %s FRESH_EXTERNAL_DIRECTORY\n' "${0##*/}" >&2
  exit 2
}

fail() {
  printf 'materialize-v4: %s\n' "$1" >&2
  exit 1
}

[[ $# -eq 1 ]] || usage

script_dir=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(git -C "$script_dir" rev-parse --show-toplevel) || fail 'cannot locate repository history'
repo=$(cd -- "$repo" && pwd -P)
[[ ! -L "$repo/verification" ]] || fail 'verification directory must not be a link'
bundle="$repo/verification/scarlett-v4"
[[ -d "$bundle" && ! -L "$bundle" ]] || fail 'bundle directory is missing or a link'

requested=$1
[[ -n "$requested" ]] || usage
parent=$(dirname -- "$requested")
name=$(basename -- "$requested")
[[ "$name" != . && "$name" != .. && -n "$name" ]] || fail 'invalid output directory name'
[[ -d "$parent" ]] || fail 'output parent directory must already exist'
parent=$(cd -- "$parent" && pwd -P)
destination="$parent/$name"
[[ ! -e "$destination" && ! -L "$destination" ]] || fail 'output directory must not exist'
case "$destination/" in
  "$repo/"*) fail 'output directory must be outside the repository' ;;
esac

pin=5b8693e1df23f079fc7a54ab1569e333f4e59fc0
git -C "$repo" cat-file -e "$pin^{commit}" 2>/dev/null || fail 'pinned Git commit is unavailable locally'

stage=$(mktemp -d "$parent/.materialize-v4.XXXXXXXX") || fail 'cannot create staging directory'
cleanup() {
  if [[ -n ${stage:-} && -d "$stage" ]]; then
    rm -rf -- "$stage"
  fi
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

tracked_file="$stage/.tracked-paths"
git -C "$repo" ls-files -z -- verification/scarlett-v4 > "$tracked_file" || fail 'cannot enumerate tracked bundle files'
declare -A tracked=()
while IFS= read -r -d '' path; do
  prefix=verification/scarlett-v4/
  [[ "$path" == "$prefix"* ]] || fail 'unexpected tracked path outside bundle'
  relative=${path#"$prefix"}
  [[ -n "$relative" ]] || fail 'invalid tracked bundle path'
  tracked["$relative"]=1
  source="$repo/$path"
  [[ -f "$source" && ! -L "$source" ]] || fail "tracked bundle file is missing or not regular: $relative"
  cursor="$repo/verification/scarlett-v4"
  remaining=$relative
  while [[ "$remaining" == */* ]]; do
    component=${remaining%%/*}
    cursor="$cursor/$component"
    [[ ! -L "$cursor" ]] || fail "tracked bundle path traverses a link: $relative"
    remaining=${remaining#*/}
  done
  target="$stage/$relative"
  mkdir -p -- "$(dirname -- "$target")"
  cp -p -- "$source" "$target" || fail "cannot copy tracked bundle file: $relative"
done < "$tracked_file"
rm -- "$tracked_file"

historical_paths=(
  checks/http/audit/summary.json
  factory-legacy-api-schema.json
  factory-openapi-original.json
  http/classification.json
  http/controls.json
  http/corrections.json
  http/families.json
  http/ops_table.json
)
for relative in "${historical_paths[@]}"; do
  [[ -z ${tracked[$relative]+x} ]] || fail "historical file is now tracked in the current bundle: $relative"
  object="$pin:verification/scarlett-v4/$relative"
  type=$(git -C "$repo" cat-file -t "$object" 2>/dev/null) || fail "pinned historical file is unavailable: $relative"
  [[ "$type" == blob ]] || fail "pinned historical path is not a file: $relative"
  target="$stage/$relative"
  mkdir -p -- "$(dirname -- "$target")"
  git -C "$repo" cat-file blob "$object" > "$target" || fail "cannot extract pinned historical file: $relative"
done

[[ -f "$stage/SHA256SUMS" && ! -L "$stage/SHA256SUMS" ]] || fail 'checksum manifest is missing'
declare -A expected=()
while IFS= read -r line || [[ -n "$line" ]]; do
  [[ "$line" =~ ^([0-9a-f]{64})\ \ ([A-Za-z0-9._/-]+)$ ]] || fail 'checksum manifest has an invalid entry'
  digest=${BASH_REMATCH[1]}
  relative=${BASH_REMATCH[2]}
  [[ "$relative" != /* && "$relative" != SHA256SUMS && "$relative" != *//* ]] || fail 'checksum manifest has an invalid path'
  case "/$relative/" in
    */../*|*/./*) fail 'checksum manifest path escapes or aliases the bundle' ;;
  esac
  [[ -z ${expected[$relative]+x} ]] || fail "duplicate checksum manifest path: $relative"
  expected["$relative"]=$digest
done < "$stage/SHA256SUMS"

for relative in "${historical_paths[@]}"; do
  [[ -n ${expected[$relative]+x} ]] || fail "historical path is not listed in the checksum manifest: $relative"
done
for relative in http/classification.yaml http/controls.yaml http/corrections.yaml http/families.yaml http/ops_table.yaml; do
  [[ -n ${tracked[$relative]+x} ]] || fail "migrated HTTP source is not a tracked bundle file: $relative"
  [[ -n ${expected[$relative]+x} ]] || fail "migrated HTTP source is not listed in the checksum manifest: $relative"
done

while IFS= read -r -d '' path; do
  [[ -f "$path" && ! -L "$path" ]] || fail 'staged bundle contains a non-regular file'
  relative=${path#"$stage/"}
  [[ "$relative" == "$path" ]] && fail 'staging path escaped its root'
  [[ "$relative" == SHA256SUMS ]] && continue
  [[ -n ${expected[$relative]+x} ]] || fail "file is not listed in the checksum manifest: $relative"
  unset 'expected[$relative]'
done < <(find "$stage" -type f -print0)
[[ ${#expected[@]} -eq 0 ]] || fail "manifest entry is missing from the bundle: ${!expected[*]}"
[[ -z $(find "$stage" -type l -print -quit) ]] || fail 'staged bundle contains a link'

(
  cd -- "$stage"
  sha256sum --check --strict SHA256SUMS > /dev/null
) || fail 'bundle checksum verification failed'

mv -Tn -- "$stage" "$destination" || fail 'cannot publish staged bundle'
[[ ! -e "$stage" && ! -L "$stage" && -d "$destination" && ! -L "$destination" ]] || fail 'output directory appeared before publication'
stage=
trap - EXIT HUP INT TERM
printf '%s\n' "$destination"
