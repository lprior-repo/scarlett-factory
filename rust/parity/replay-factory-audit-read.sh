#!/usr/bin/env bash
# Run inside the warmed Factory lab's loopback-only namespace.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the audit replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/factory-audit-read-replay.XXXXXX")
printf 'Audit read replay: %s\n' "$recording"
export TZ=UTC
cleanup() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
        -c "DELETE FROM audit_events WHERE id::text LIKE 'e2000000-0000-4000-8000-%'"
}
trap cleanup EXIT
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/factory-audit-read-fixtures.sql"
inputs=$source_dir/audit-read-inputs.jsonl
"$recorder" app record "$recording" --name factory-audit-read --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases/http
jq -e '(.events | length) == 50 and has("nextCursor") and (.events[0].id | endswith("000000000001"))' \
    "$cases/audit-default-page.body" >/dev/null
# The second page starts at the 51st event of the full trail (Node's audit-limit-high-clamped-200 order).
jq -e --slurpfile all "$cases/audit-limit-high-clamped-200.body" \
    '(.events | length) == 50 and .events[0].id == $all[0].events[50].id' \
    "$cases/audit-second-page-via-before.body" >/dev/null
jq -e '(.events | length) == 121 and (has("nextCursor") | not)' "$cases/audit-limit-high-clamped-200.body" >/dev/null
jq -e '(.events | length) == 1' "$cases/audit-limit-zero-clamped-to-one.body" >/dev/null
jq -e '(.events | length) == 7' "$cases/audit-limit-parseint-prefix-digits.body" >/dev/null
jq -e '(.events | length) == 1' "$cases/audit-limit-negative-clamped-to-one.body" >/dev/null
jq -e '(.events | length) == 50' "$cases/audit-limit-garbage-default-50.body" >/dev/null
jq -e '[.events[].action | startswith("factory.board.") or startswith("factory.skill.")] | all' \
    "$cases/audit-namespace-filter-board-skill.body" >/dev/null
jq -e '[.events[].actorId] | all(. == "scarlett-parity-actor-a")' "$cases/audit-actor-filter.body" >/dev/null
for case in unknown-namespace-400 unknown-action-400 namespace-action-disjoint-400; do
    jq -e 'has("error")' "$cases/audit-$case.body" >/dev/null
done
jq -e '[.events[].id | endswith("000000000300") or endswith("000000000301")] | all' \
    "$cases/audit-other-project-rows-excluded.body" >/dev/null
jq -e '(.events | length) == 0' "$cases/audit-empty-trail.body" >/dev/null
jq -e '(.events | length) == 0' "$cases/audit-uppercase-project-id-empty-trail.body" >/dev/null
jq -e '(.events | length) == 2' "$cases/audit-other-project-rows-excluded.body" >/dev/null
# A non-UUID `before` id reaches Postgres unchecked: Factory's 500 carries Postgres's message.
jq -e '. == {error:"internal_error", message:"invalid input syntax for type uuid: \"not-a-uuid\""}' "$cases/audit-before-non-uuid-id-original.body" >/dev/null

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
