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
        printf 'Run the decision replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "${TMPDIR:-/tmp}/factory-decision-list-replay.XXXXXX")
printf 'Decision list replay: %s\n' "$recording"
export TZ=UTC
cleanup() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
        -c "DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-decision-list-%'"
}
trap cleanup EXIT
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/factory-decision-list-fixtures.sql"
inputs=$source_dir/factory-decision-list-inputs.jsonl
"$recorder" app record "$recording" --name factory-decision-list --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases/http
cmp -- "$cases/decisions-summary.body" "$cases/decisions-unrecognized-statuses.body"
cmp -- "$cases/decisions-summary.body" "$cases/decisions-max-date-cursor.body"
cmp -- "$cases/decisions-tied-next.body" "$cases/decisions-offset-cursor.body"
cmp -- "$cases/decisions-empty.body" "$cases/decisions-before-oldest.body"
jq -e '(.decisions | length) == 14 and (has("nextCursor") | not)
    and .decisions[0].role == "work" and .decisions[1].source == null and .decisions[2].type == "unknown"
    and .decisions[3].role == "12345678901234567890123456789012"
    and .decisions[3].lastError[-1:] == "\uD83E\uDD80"
    and .decisions[3].createdAt == "2026-01-04T08:00:00.001Z"
    and .decisions[3].completedAt == "2026-01-05T01:02:03.000Z"' "$cases/decisions-summary.body" >/dev/null
jq -e '[.decisions[]|[.id[-3:], .canRetry, .failureCode]] == [
    ["008",false,"plan_awaiting_approval"],["007",true,null],["005",false,"run_failed"],
    ["003",false,"run_failed"],["004",true,"unknown"],["002",true,"run_failed"],
    ["001",false,"run_failed"],["006",false,"run_failed"]]' "$cases/decisions-failed.body" >/dev/null
jq -e '[.decisions[].id[-3:]] == ["012","011"] and (.nextCursor | length) > 0' "$cases/decisions-tied-next.body" >/dev/null
jq -e '[.decisions[].id[-3:]] == ["010"] and (.nextCursor | length) > 0' "$cases/decisions-cursor-millisecond-floor.body" >/dev/null
jq -e '(.decisions|length) == 50 and .decisions[0].id[-3:] == "155" and .decisions[-1].id[-3:] == "106" and has("nextCursor")' "$cases/decisions-capped.body" >/dev/null
jq -e '(.decisions|length) == 25 and .decisions[-1].id[-3:] == "131" and has("nextCursor")' "$cases/decisions-default-limit.body" >/dev/null
for case in invalid-date invalid-cursor; do
    jq -e '. == {error:"invalid_cursor"}' "$cases/decisions-$case.body" >/dev/null
done
for case in foreign-project malformed-project; do
    jq -e '. == {error:"Project not found"}' "$cases/decisions-$case.body" >/dev/null
done

"$recorder" app replay "$recording"
report=$recording/replay.json
native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$recording" --build "$native" --json > "$report" || {
    cat -- "$report"
    exit 1
}
count=$(wc -l < "$inputs")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$report"
