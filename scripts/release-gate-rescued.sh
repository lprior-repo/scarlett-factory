#!/usr/bin/env bash
set -euo pipefail
CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
umask 077

usage='Usage: release-gate-rescued.sh [--print-stages] <head> [<base>]'
print_only=0
case "${1:-}" in
  --print-stages) print_only=1; shift ;;
  '') echo "$usage" >&2; exit 2 ;;
esac
(( $# == 1 || $# == 2 )) || { echo "$usage" >&2; exit 2; }
head=${1:?head is required}
base=${2:-origin/main}
head_sha=$(git rev-parse --verify --quiet "$head^{commit}") ||
  { echo "unknown head: $head" >&2; exit 2; }
base_sha=$(git rev-parse --verify --quiet "$base^{commit}") ||
  { echo "unknown base: $base" >&2; exit 2; }

require_pinned() {
  local phase=$1 actual status
  actual=$(git rev-parse HEAD) || { echo "cannot read checkout HEAD at $phase" >&2; exit 1; }
  [[ "$actual" == "$head_sha" ]] ||
    { echo "checkout HEAD $actual is not supplied head $head at $phase" >&2; exit 1; }
  status=$(git status --porcelain) || { echo "cannot read checkout status at $phase" >&2; exit 1; }
  [[ -z "$status" ]] || { echo "checkout is not clean at $phase" >&2; exit 1; }
}

require_pinned before
diff_file=$(mktemp)
trap 'rm -f -- "$diff_file"' EXIT
if ! git diff --name-only -z --no-renames "$base_sha" "$head_sha" >"$diff_file"; then
  echo "cannot diff $base_sha..$head_sha" >&2
  exit 1
fi
mapfile -d '' -t paths <"$diff_file"
if (( ${#paths[@]} == 0 )); then
  echo "no changed paths between $base and $head: nothing to gate"
  if (( ! print_only )); then
    cargo run --locked -p scarlett-requirements -- merge-ci
  fi
  require_pinned after
  exit 0
fi

have_tools=0 have_crates=0 have_wasm=0 have_db=0 have_pg=0 have_board=0 unknown=0
for p in "${paths[@]}"; do
  case "$p" in
    crates/scarlett-server/tests/board_browser.rs | tools/package/*)
      have_board=1 have_crates=1 ;;
    crates/scarlett-web/*) have_wasm=1 have_crates=1 have_board=1 ;;
    crates/scarlett-runtime/* | crates/scarlett-server/* | crates/scarlett-core/* | crates/scarlett-types/* | crates/scarlett-router/* | crates/replay-db-rs/* | crates/ai-deals-core/*)
      have_crates=1
      case "$p" in
        crates/scarlett-runtime/* | crates/scarlett-server/* | crates/replay-db-rs/*) have_db=1 ;;
      esac
      ;;
    crates/* | tools/* | tests/* | verification/*) have_crates=1 ;;
    migrations/*) have_db=1 have_pg=1 ;;
    deploy/*) have_pg=1 ;;
    scripts/* | .moon/* | moon.yml | .env.example | docker-compose.yml | rust-toolchain.toml)
      have_tools=1 ;;
    Cargo.toml | Cargo.lock) have_crates=1 have_tools=1 ;;
    *) unknown=1 ;;
  esac
done

stages=()
if (( unknown )); then
  stages=(tools crates web-wasm database postgres-safety board-browser)
else
  (( have_tools )) && stages+=(tools)
  (( have_crates )) && stages+=(crates)
  (( have_wasm )) && stages+=(web-wasm)
  (( have_db )) && stages+=(database)
  (( have_pg )) && stages+=(postgres-safety)
  (( have_board )) && stages+=(board-browser)
fi
if (( ${#stages[@]} == 0 )); then
  echo "no changed paths between $base and $head: nothing to gate"
  if (( ! print_only )); then
    cargo run --locked -p scarlett-requirements -- merge-ci
  fi
  require_pinned after
  exit 0
fi

if (( print_only )); then
  require_pinned after
  printf '%s\n' "${stages[@]}"
  exit 0
fi

failed=()
for stage in "${stages[@]}"; do
  echo "== release gate (rescued $head): $stage"
  bash scripts/release-gate.sh "$stage" || failed+=("$stage")
  require_pinned "during $stage"
done
if (( ${#failed[@]} > 0 )); then
  echo "rescued landing blocked by release gate: ${failed[*]}" >&2
  exit 1
fi
cargo run --locked -p scarlett-requirements -- merge-ci
require_pinned after
echo "rescued landing allowed: ${stages[*]}"
