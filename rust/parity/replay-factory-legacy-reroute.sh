#!/usr/bin/env bash
# Legacy (dry-run) reroute writes: the shipped work-items storage records each move against a
# private database (factory-legacy-reroute-generate.mjs), then the native apply_move replays the
# recorded inputs against the same schema and compares the resulting rows.
set -euo pipefail
if (($# != 1)); then
    printf 'usage: %s LAB\n' "${0##*/}" >&2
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
export TZ=UTC MASTRA_TELEMETRY_DISABLED=1
dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists --force scarlett_rust_parity >/dev/null
createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
LAB=$lab PARITY_DIR=$here node "$here/factory-legacy-reroute-generate.mjs"
cd -- "$here/../app"
cargo test replays_recorded_legacy_reroutes -- --ignored --nocapture
printf 'PASS legacy reroute writes: every recorded case replayed through apply_move\n'
