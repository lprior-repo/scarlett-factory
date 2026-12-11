#!/usr/bin/env bash
set -euo pipefail

if [[ -n ${FAKE_PROVIDER_SERVER:-} ]]; then
  realpath -e -- "$FAKE_PROVIDER_SERVER"
  exit 0
fi

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
MANIFEST="$ROOT/fake-provider/Cargo.toml"
cargo build --locked --release --manifest-path "$MANIFEST" >&2
target_dir=$(cargo metadata --no-deps --format-version 1 --manifest-path "$MANIFEST" | jq -er .target_directory)
binary="$target_dir/release/fake-provider"
[[ -x $binary ]] || { printf 'fake-provider binary missing: %s\n' "$binary" >&2; exit 2; }
printf '%s\n' "$binary"
