#!/usr/bin/env bash
# Builds the native-only release binary (the comparison original is compiled out) and runs it
# with PATH set to a directory without Node or npm. The caller's environment is inherited
# (DATABASE_URL, FACTORY_CREDENTIAL_ENCRYPTION_KEY, PORT, HOST, ...).
# Usage: launch-native-release.sh [--build-only]
set -euo pipefail

app=$(cd "$(dirname "$0")/../app" && pwd)
export RUSTC_WRAPPER= CARGO_NET_OFFLINE=true
cargo +1.97.1 build --release --locked --features native-only --bin dev --manifest-path "$app/Cargo.toml"
binary=${CARGO_TARGET_DIR:-$app/target}/release/dev

[[ ${1:-} == --build-only ]] && { printf '%s\n' "$binary"; exit 0; }
exec env PATH=/nonexistent "$binary"
