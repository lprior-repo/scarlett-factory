#!/usr/bin/env bash
set -euo pipefail
if (($# != 1)); then
  printf 'usage: %s SHIPPED_FACTORY_SOURCE\n' "${0##*/}" >&2
  exit 2
fi
source_root=$(realpath -e -- "$1")
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
target_root=${CARGO_TARGET_DIR:-${TMPDIR:?}/scarlett-stream-cancel-native-target}
mkdir -p "$target_root"
export CARGO_TARGET_DIR=$target_root
cargo build --locked --manifest-path "$here/../app/Cargo.toml" --bin dev
SCARLETT_PARITY_PG_PORT=54347 SCARLETT_PARITY_DISPOSABLE_DB=yes NATIVE_ONLY=yes STREAM_CANCEL_ORACLE=yes PROVIDER_ENDPOINTS=loopback \
  "$here/run-factory-mastra-api-agent-generate-http-oracle.sh" \
  "$source_root" "$target_root/debug/dev"
