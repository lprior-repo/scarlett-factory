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
    --setenv SCARLETT_CREDENTIAL_READ_DB postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/scarlett_credential_reads \
    --setenv SCARLETT_CREDENTIAL_READ_RECEIPTS "$lab/receipts.json" \
    /usr/bin/bash -euo pipefail -c '
        initdb -D "$TMPDIR/data" -U factory -A trust --locale=C.UTF-8 >"$TMPDIR/initdb.log"
        pg_ctl -D "$TMPDIR/data" -w -l "$TMPDIR/pg.log" -o "-p "$SCARLETT_PARITY_PG_PORT" -h 127.0.0.1 -k $TMPDIR" start >/dev/null || exit 1
        pg_ctl -D "$TMPDIR/data" status >/dev/null || exit 1
        trap '\''pg_ctl -D "$TMPDIR/data" -m fast -w stop >/dev/null'\'' EXIT
        createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory scarlett_credential_reads
        jq -s . "$1/factory-model-credential-reads-original.jsonl" >"$SCARLETT_CREDENTIAL_READ_RECEIPTS"
        "$3" matches_installed_factory_credential_reads --list | grep -q "matches_installed_factory_credential_reads: test$"
        "$3" matches_installed_factory_credential_reads --ignored --nocapture
    ' bash "$root" "$modules" "$tests"
