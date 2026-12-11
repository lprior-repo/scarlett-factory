#!/usr/bin/env bash
# Run inside the warmed Factory lab's loopback-only namespace.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the queue replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
app=$(realpath -e -- "${SCARLETT_SHIPPED_APP:-$lab}")
recordings=$(realpath -e -- "${SCARLETT_PARITY_RECORDINGS_DIR:-${TMPDIR:-/tmp}}")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$recordings/factory-run-queue-replay.XXXXXX")
printf 'Run queue replay: %s\n' "$recording"
export TZ=UTC
unset SCARLETT_PARITY_COLD_RUN_QUEUE
cleanup() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
DROP TRIGGER IF EXISTS parity_hold_run_queue ON factory_deferred_decisions;
DROP FUNCTION IF EXISTS parity_hold_run_queue();
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-run-queue-%';
DELETE FROM factory_board_items WHERE id IN (
    '72000000-0000-4000-8000-000000000123',
    '72000000-0000-4000-8000-000000000321',
    '72000000-0000-4000-8000-000000000111'
);
COMMIT;
SQL
}
trap cleanup EXIT
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/factory-run-queue-fixtures.sh"; factory_run_queue_fixtures_sql)

"$recorder" app record "$recording" --name factory-run-queue --http --no-traps \
    --inputs "$source_dir/factory-run-queue-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$app" run dev
cases=$recording/rust/app-cases/http
if grep -Fq '[..]' "$cases"/*.body; then
    printf 'The original run queue responses changed between recordings.\n' >&2
    exit 1
fi
cmp -- "$cases/run-queue-empty.body" "$cases/run-queue-uppercase-project.body"
jq -e '.running == 1 and .slots.inUse == 0 and .queuedCount == 4
    and .queuedByLane == {"automated":3,"interactive":1}
    and .queued[0].workItem.title == "Reopened issue card"
    and .queued[1].workItem.phase == "done"
    and .queued[2].queuedSince == "2099-01-01T00:00:00.000Z"
    and .queued[3].workItem == null' "$cases/run-queue-claimed-and-waiting.body" >/dev/null
jq -e '.queuedCount == 55 and (.queued | length) == 50
    and [.queued[:3][] | [.lane, .position]] == [["interactive",1],["interactive",2],["automated",1]]
    and .queued[-1].position == 48' "$cases/run-queue-capped-lanes.body" >/dev/null
jq -e '.error == "internal_error" and .message ==
    "Board item 72000000-0000-4000-8000-000000000111 has no work item 71000000-0000-4000-8000-000000000111."' \
    "$cases/run-queue-corrupt-linked-work-item.body" >/dev/null
"$recorder" app replay "$recording"
report=$recording/replay.json
# An absolute Bash launcher gives the candidate no npm or Node on PATH.
native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$recording" --build "$native" --json > "$report" || {
    cat -- "$report"
    exit 1
}
jq -e '.total == 9 and .passed == .total and .fallback.names == []' "$report" || {
    cat -- "$report"
    exit 1
}
