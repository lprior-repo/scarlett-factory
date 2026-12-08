#!/usr/bin/env bash
# Legacy (dry-run) reroute writes: the shipped work-items storage records each move against a
# private database (factory-legacy-reroute-generate.mjs). The recording must match the committed
# fixtures the native store test includes, then the native apply_move replays the recorded inputs.
set -euo pipefail
if (($# != 2)); then
    printf 'usage: %s LAB OUT\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The legacy reroute replay requires the disposable parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the legacy reroute replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
out=$(realpath -e -- "$2")
export TZ=UTC MASTRA_TELEMETRY_DISABLED=1
dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists --force scarlett_rust_parity >/dev/null
createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
LAB=$lab PARITY_DIR=$here OUT_DIR=$out node "$here/factory-legacy-reroute-generate.mjs"
# Only stage_history[*].enteredAt is wall-clock; every other recorded value must match exactly.
mask='(.cases[].snapshot.work_items[].stage_history[]? | select(has("enteredAt") and (.enteredAt | type) == "string") | .enteredAt) |= "<ts>"'
if ! cmp -s -- "$out/factory-legacy-reroute-schema.sql" "$here/factory-legacy-reroute-schema.sql" ||
    ! cmp -s <(jq -S "$mask" "$out/factory-legacy-reroute-cases.json") <(jq -S "$mask" "$here/factory-legacy-reroute-cases.json"); then
    printf 'Recorded fixtures differ from the committed fixtures; regenerate and commit them.\n' >&2
    exit 1
fi
# The sandbox root is read-only and clears the environment: put the pinned toolchain on PATH and
# build into the run's own output directory.
export PATH="/home/lewis/.rustup/toolchains/1.97.1-x86_64-unknown-linux-gnu/bin:$PATH"
export CARGO_HOME=/cache/cargo-shared RUSTC_WRAPPER= CARGO_NET_OFFLINE=true
export CARGO_TARGET_DIR="$out/target"
cd -- "$here/../app"
cargo test --locked replays_recorded_legacy_reroutes -- --ignored --nocapture
printf 'PASS legacy reroute writes: every recorded case replayed through apply_move\n'
