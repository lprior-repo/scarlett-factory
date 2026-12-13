#!/usr/bin/env bash
set -euo pipefail

app=$(cd "$(dirname "$0")/../app" && pwd)
export RUSTC_WRAPPER= CARGO_NET_OFFLINE=true
if [[ -n ${CARGO_TARGET_DIR:-} ]]; then
  CARGO_TARGET_DIR=$(realpath -m -- "$CARGO_TARGET_DIR")
fi
(cd "$app" && cargo build --release --locked --bin dev)
binary=${CARGO_TARGET_DIR:-$app/target}/release/dev

[[ ${1:-} == --build-only ]] && { printf '%s\n' "$binary"; exit 0; }
exec env PATH=/nonexistent "$binary" "$@"
