#!/usr/bin/env bash
set -euo pipefail

app=$(cd "$(dirname "$0")/../app" && pwd)
export RUSTC_WRAPPER= CARGO_NET_OFFLINE=true
cargo +1.97.1 build --release --locked --features native-only --bin dev --manifest-path "$app/Cargo.toml"
binary=${CARGO_TARGET_DIR:-$app/target}/release/dev

[[ ${1:-} == --build-only ]] && { printf '%s\n' "$binary"; exit 0; }
exec env PATH=/nonexistent "$binary"
