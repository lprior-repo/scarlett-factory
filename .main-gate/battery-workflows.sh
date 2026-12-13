#!/usr/bin/env bash
set -uo pipefail
cd /home/lewis/src/Scarlett
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR=/home/lewis/src/Scarlett/.main-gate/target
export SCARLETT_CARGO=$(rustup which cargo)
export SCARLETT_RUSTC=$(rustup which rustc)
export PATH=/home/lewis/.local/share/mise/installs/node/24.14.0/bin:$PATH
export SCARLETT_PARITY_PG_PORT=59693
export SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes
export SCARLETT_PG_WORKFLOW_TEST_URL=postgres://factory@127.0.0.1:59693/scarlett_pg_workflow_test

echo "=== app clippy"
$SCARLETT_CARGO clippy --manifest-path rust/app/Cargo.toml --profile dev --all-targets -- -D warnings 2>&1 | grep -E '^(error|warning)' -A3 | head -30
echo "app_clippy_exit=${PIPESTATUS[0]}"

echo "=== app tests"
$SCARLETT_CARGO test --manifest-path rust/app/Cargo.toml --profile dev 2>&1 | tail -4
echo "app_tests_exit=${PIPESTATUS[0]}"

echo "=== unit gate"
rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205 2>&1 | tail -6
echo "unit_exit=${PIPESTATUS[0]}"

P2=46317
echo "=== replay port=$P2"
bash rust/parity/run-rust-anything-app-replay.sh --build "$CARGO_TARGET_DIR/debug/dev" --port "$P2" --ui-dist "$PWD/node_modules/mastra/dist/factory" --timeout 120 2>&1 | tail -4
echo "replay_exit=${PIPESTATUS[0]}"

echo "=== crate tests"
for c in app mastra-contracts factory-turn factory-boards factory-processors factory-board-engine factory-gitlab factory-github mastra-pg factory-live-sessions mastra-sessions mastra-memory; do
    printf '%-24s ' "$c"
    $SCARLETT_CARGO test --manifest-path "rust/$c/Cargo.toml" 2>&1 | grep -E 'test result:' | awk '{f+=$5; p+=$3} END {printf "passed=%d failed=%d\n", p, f}'
done
printf '%-24s ' "fake-provider"
$SCARLETT_CARGO test --manifest-path rust/parity/fake-provider/Cargo.toml 2>&1 | grep -E 'test result:' | awk '{f+=$5; p+=$3} END {printf "passed=%d failed=%d\n", p, f}'
echo "=== battery done"