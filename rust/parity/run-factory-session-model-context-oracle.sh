#!/usr/bin/env bash
set -euo pipefail

modules=$(realpath -e -- "${1:?usage: $0 PINNED_NODE_MODULES NATIVE_TEST_BINARY}")
tests=$(realpath -e -- "${2:?usage: $0 PINNED_NODE_MODULES NATIVE_TEST_BINARY}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
trap 'rm -rf -- "$lab"' EXIT
mkdir "$lab/home"
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
    --ro-bind / / --bind "$lab" "$lab" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv TMPDIR "$lab" \
    --setenv TZ UTC --setenv MASTRA_TELEMETRY_DISABLED 1 \
    --setenv SCARLETT_SESSION_POLICY_DISPOSABLE_DB yes \
    --setenv SCARLETT_SESSION_POLICY_TEST_URL postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/scarlett_session_policy \
    --setenv SCARLETT_SESSION_POLICY_RECEIPTS "$lab/receipts.jsonl" \
    /usr/bin/bash -euo pipefail -c '
        initdb -D "$TMPDIR/data" -U factory -A trust --locale=C.UTF-8 >"$TMPDIR/initdb.log"
        pg_ctl -D "$TMPDIR/data" -w -l "$TMPDIR/pg.log" -o "-p "$SCARLETT_PARITY_PG_PORT" -h 127.0.0.1 -k $TMPDIR" start >/dev/null || exit 1
        pg_ctl -D "$TMPDIR/data" status >/dev/null || exit 1
        trap '\''pg_ctl -D "$TMPDIR/data" -m fast -w stop >/dev/null'\'' EXIT
        createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory scarlett_session_policy
        cp "$1/factory-session-model-context-receipts.jsonl" "$SCARLETT_SESSION_POLICY_RECEIPTS"
        count=$(jq -s length "$SCARLETT_SESSION_POLICY_RECEIPTS")
        [[ "$count" == "$(jq length "$1/factory-session-model-context-fixtures.json")" ]]
        "$3" replay_installed_postgres_policy --list | grep -q "replay_installed_postgres_policy: test$"
        "$3" replay_installed_postgres_policy --ignored --nocapture
        printf "Matched %s shipped Mastra session policy receipts against PostgreSQL.\n" "$count"
    ' bash "$root" "$modules" "$tests"
