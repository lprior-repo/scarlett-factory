#!/usr/bin/env bash
set -uo pipefail
cd /home/lewis/src/Scarlett
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR=/home/lewis/src/Scarlett/.main-gate/target
export RUSTC=$(rustup which rustc)
export RUSTC_SCOPED_INNER=
export SCARLETT_CARGO=$(rustup which cargo)
export SCARLETT_PARITY_PG_PORT=59693
export SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes
export SCARLETT_PG_WORKFLOW_TEST_URL=postgres://factory@127.0.0.1:59693/scarlett_pg_workflow_test
export PATH=/home/lewis/.local/share/mise/installs/node/24.14.0/bin:$PATH
T=$CARGO_TARGET_DIR
echo "=== app clippy"
$SCARLETT_CARGO clippy --manifest-path rust/app/Cargo.toml --all-targets -- -D warnings 2>&1 | tail -3
echo "app_clippy_exit=${PIPESTATUS[0]}"
echo "=== app tests"
$SCARLETT_CARGO test --manifest-path rust/app/Cargo.toml --profile dev 2>&1 | tail -4
echo "app_tests_exit=${PIPESTATUS[0]}"
echo "=== unit gate"
rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205 2>&1 | tail -6
echo "unit_exit=${PIPESTATUS[0]}"
echo "=== replay port=46317"
bash rust/parity/run-rust-anything-app-replay.sh --build "$CARGO_TARGET_DIR/debug/dev" --port 46317 --ui-dist "$PWD/node_modules/mastra/dist/factory" --timeout 120 2>&1 | tail -4
echo "replay_exit=${PIPESTATUS[0]}"
echo "=== crate tests"
for c in mastra-contracts factory-turn factory-boards factory-processors factory-board-engine factory-gitlab factory-github mastra-pg factory-live-sessions mastra-sessions mastra-memory; do
    printf '%-24s ' "$c"
    $SCARLETT_CARGO test --manifest-path "rust/$c/Cargo.toml" 2>&1 | grep -E 'test result:' | awk '{for(i=1;i<=NF;i++){if($i=="passed;")p=$(i-1);if($i=="failed;")f=$(i-1)} tp+=p; tf+=f} END {printf "passed=%d failed=%d\n", tp, tf}'
done
echo "=== battery done"