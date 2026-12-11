#!/usr/bin/env bash
set -uo pipefail
cd /home/lewis/src/Scarlett
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR=/home/lewis/src/Scarlett/.main-gate/target
export SCARLETT_CARGO=$(rustup which cargo)
export SCARLETT_RUSTC=$(rustup which rustc)
export SCARLETT_PARITY_PG_PORT=59693
export SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes
export SCARLETT_PG_WORKFLOW_TEST_URL=postgres://factory@127.0.0.1:59693/scarlett_pg_workflow_test
for c in app mastra-contracts factory-turn factory-boards factory-processors factory-board-engine factory-gitlab factory-github mastra-pg factory-live-sessions mastra-sessions mastra-memory; do
    printf '%-24s ' "$c"
    $SCARLETT_CARGO test --manifest-path "rust/$c/Cargo.toml" 2>&1 | grep -E 'test result:' | awk '{for(i=1;i<=NF;i++){if($i=="passed;")p=$(i-1);if($i=="failed;")f=$(i-1)} tp+=p; tf+=f} END {printf "passed=%d failed=%d\n", tp, tf}'
done
printf '%-24s ' "fake-provider"
$SCARLETT_CARGO test --manifest-path rust/parity/fake-provider/Cargo.toml 2>&1 | grep -E 'test result:' | awk '{for(i=1;i<=NF;i++){if($i=="passed;")p=$(i-1);if($i=="failed;")f=$(i-1)} tp+=p; tf+=f} END {printf "passed=%d failed=%d\n", tp, tf}'
echo "=== crates done"