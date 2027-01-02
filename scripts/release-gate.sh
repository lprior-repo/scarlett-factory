#!/usr/bin/env bash
# Runs the release gate as a normal user, against throwaway databases.
# Usage: release-gate.sh [tools|crates|web-wasm|database|postgres-safety|board-browser|speed]
# Without an argument it checks every tool first, runs every part, and fails if
# any part failed. With an argument it runs that part only.
set -euo pipefail
(( $# <= 1 )) || {
  echo 'Usage: release-gate.sh [tools|crates|web-wasm|database|postgres-safety|board-browser|speed]' >&2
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
    require bwrap postgres chromium wasm
    bash scripts/with-disposable-postgres.sh --workflow-lab true
    ;;
  crates)
    require bwrap postgres chromium
    sandbox_toolchain
    export SCARLETT_TEST_DISPOSABLE_DB=yes
    bash scripts/with-disposable-postgres.sh --workflow-lab \
      cargo test --locked --no-fail-fast --workspace
    SCARLETT_DST_CASES=100000 "$SCARLETT_CARGO" test --locked --release -p scarlett-flow --test dst_random -- --nocapture
    "$SCARLETT_CARGO" test --locked --release -p scarlett-flow --test recorded_cases -- --nocapture
    "$SCARLETT_CARGO" test --locked --release -p scarlett-flow --test fanout_patterns -- --nocapture
    ;;
  web-wasm)
    require wasm
    cargo check --locked -p scarlett-web --target wasm32-unknown-unknown
    ;;
  database)
    require bwrap postgres
    sandbox_toolchain
    export SCARLETT_TEST_DISPOSABLE_DB=yes
    bash scripts/with-disposable-postgres.sh --workflow-lab bash scripts/ci-database-tests.sh
    ;;
  postgres-safety)
    require postgres
    export SCARLETT_TEST_DISPOSABLE_DB=yes
    bash scripts/with-disposable-postgres.sh bash scripts/ci-postgres-safety.sh
    ;;
  board-browser)
    require bwrap postgres chromium
    sandbox_toolchain
    command -v chromedriver >/dev/null 2>&1 ||
      { echo 'chromedriver is missing: install Chromium so that "chromedriver" is on PATH.' >&2; exit 1; }
    export SCARLETT_TEST_DISPOSABLE_DB=yes
    dist=$(mktemp -d "${TMPDIR:-/tmp}/scarlett-board-browser-XXXXXX")
    trap 'rm -rf -- "$dist"' EXIT
    cargo run --locked --manifest-path tools/package/Cargo.toml \
      --bin build-web -- --repo-root . "$dist" >/dev/null
    bash scripts/with-disposable-postgres.sh \
      env SCARLETT_BOARD_BROWSER_DIST="$dist" \
      "$SCARLETT_CARGO" test --locked -p scarlett-server --test board_browser -- --ignored
    ;;
  speed)
    require bwrap postgres
    sandbox_toolchain
    export SCARLETT_TEST_DISPOSABLE_DB=yes SCARLETT_THROUGHPUT_RELEASE=1
    bash scripts/with-disposable-postgres.sh --workflow-lab \
      "$SCARLETT_CARGO" test --locked --release -p scarlett-runtime --test durable_flow -- --ignored --test-threads=1 throughput::release_throughput_gate throughput::step_latency_gate throughput::takeover_thousand_live_runs_gate
    ;;
  all)
    bash scripts/release-gate.sh tools
    failed=()
    for part in crates web-wasm database postgres-safety board-browser speed; do
      echo "== release gate: $part"
      bash scripts/release-gate.sh "$part" || failed+=("$part")
    done
    if (( ${#failed[@]} > 0 )); then
      echo "release gate FAILED: ${failed[*]}" >&2
      exit 1
    fi
    cargo run --locked -p scarlett-requirements -- merge-ci
    echo 'release gate passed'
    ;;
  *)
    echo "unknown part: $1" >&2
    exit 2
    ;;
esac
