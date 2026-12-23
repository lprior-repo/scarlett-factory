#!/usr/bin/env bash
# Runs the release gate as a normal user, against throwaway databases.
# Usage: release-gate.sh [tools|crates|workers|web-wasm|database|postgres-safety]
# Without an argument it checks every tool first, runs every part, and fails if
# any part failed. With an argument it runs that part only.
set -euo pipefail
(( $# <= 1 )) || {
  echo 'Usage: release-gate.sh [tools|crates|workers|web-wasm|database|postgres-safety]' >&2
  exit 2
}
CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
umask 077
# A shell may still name a real database. No part may ever use it.
unset DATABASE_URL SCARLETT_PG_TEST_URL
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null

require() { bash scripts/require-tool.sh user cargo "$@"; }
sandbox_toolchain() {
  SCARLETT_CARGO="$(rustup which cargo)"
  SCARLETT_RUSTC="$(rustup which rustc)"
  export SCARLETT_CARGO SCARLETT_RUSTC
}

case "${1:-all}" in
  tools)
    require bwrap postgres chromium embedding wasm
    bash scripts/with-disposable-postgres.sh --workflow-lab true
    ;;
  crates)
    require bwrap postgres chromium embedding
    sandbox_toolchain
    export SCARLETT_PARITY_DISPOSABLE_DB=yes
    bash scripts/with-disposable-postgres.sh --workflow-lab \
      cargo test --locked --no-fail-fast -p scarlett-core -p scarlett-runtime -p scarlett-server -p scarlett-web
    ;;
  workers)
    require
    for crate in verification/legacy-rust/velvet-merge-rs verification/legacy-rust/velvet-feeder-rs verification/legacy-rust/velvet-fleet-config-rs verification/legacy-rust/review-approval-rs verification/legacy-rust/deploy-native-rs; do
      cargo test --locked --manifest-path "$crate/Cargo.toml"
    done
    ;;
  web-wasm)
    require wasm
    cargo check --locked -p scarlett-web --target wasm32-unknown-unknown
    ;;
  database)
    require bwrap postgres
    sandbox_toolchain
    export SCARLETT_PARITY_DISPOSABLE_DB=yes
    bash scripts/with-disposable-postgres.sh bash scripts/ci-database-tests.sh
    ;;
  postgres-safety)
    require postgres
    export SCARLETT_PARITY_DISPOSABLE_DB=yes
    bash scripts/with-disposable-postgres.sh bash scripts/ci-postgres-safety.sh
    ;;
  all)
    bash scripts/release-gate.sh tools
    failed=()
    for part in crates workers web-wasm database postgres-safety; do
      echo "== release gate: $part"
      bash scripts/release-gate.sh "$part" || failed+=("$part")
    done
    if (( ${#failed[@]} > 0 )); then
      echo "release gate FAILED: ${failed[*]}" >&2
      exit 1
    fi
    echo 'release gate passed'
    ;;
  *)
    echo "unknown part: $1" >&2
    exit 2
    ;;
esac
