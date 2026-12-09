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
        printf 'Run with only loopback in an isolated network namespace.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-history-replay.XXXXXX")
printf 'Intake history replay: %s\n' "$recording"
export TZ=UTC
cleanup() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
        -c "DELETE FROM factory_intake_decisions WHERE idempotency_key LIKE 'parity-intake-history:%'"
}
trap cleanup EXIT
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/factory-intake-history-fixtures.sql"
inputs=$source_dir/factory-intake-history-inputs.jsonl
"$recorder" app record "$recording" --name factory-intake-history --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases/http

jq -e '[.notRouted[].id[-3:]] == ["001","002","003"] and .canEdit and .nextCursor == null
    and .notRouted[0].routeId == null and .notRouted[1].sourceKey == "source-2"
    and .notRouted[2].decidedAt == "2026-01-03T00:00:00.123Z"
    and (.notRouted[0] | has("arrival") | not)' "$cases/intake-not-routed.body" >/dev/null
jq -e '[.notRouted[].id[-3:]] == ["001"] and
    .nextCursor == "2026-01-02T00:00:00.012Z_77000000-0000-4000-8000-000000000001"' "$cases/intake-first-tied.body" >/dev/null
jq -e '[.notRouted[].id[-3:]] == ["002"] and
    .nextCursor == "2026-01-02T00:00:00.012Z_77000000-0000-4000-8000-000000000002"' "$cases/intake-second-tied.body" >/dev/null
jq -e '[.notRouted[].id[-3:]] == ["003"] and .nextCursor == null' "$cases/intake-final-page.body" >/dev/null
cmp "$cases/intake-final-page.body" "$cases/intake-millisecond-floor.body"
cmp "$cases/intake-second-tied.body" "$cases/intake-offset-date-cursor.body"
cmp "$cases/intake-first-tied.body" "$cases/intake-duplicate-first.body"
cmp "$cases/intake-first-tied.body" "$cases/intake-bom-limit.body"
for case in binary-limit octal-limit decimal-exponent; do
    cmp "$cases/intake-hex-limit.body" "$cases/intake-$case.body"
done
cmp "$cases/intake-not-routed.body" "$cases/intake-allowed-max.body"
cmp "$cases/intake-empty-project.body" "$cases/intake-cursor-beyond-final.body"
cmp "$cases/intake-empty-project.body" "$cases/intake-raw-uppercase-project-key.body"
for case in foreign-project malformed-project unknown-project skipped-foreign-project; do
    jq -e '. == {error:"Project not found"}' "$cases/intake-$case.body" >/dev/null
done
jq -e '. == {error:"invalid_request", message:"limit: Invalid input: expected int, received number; cursor: Too small: expected string to have >=1 characters"}' "$cases/intake-combined-issues.body" >/dev/null
jq -e '. == {error:"invalid_intake_cursor", message:"The cursor is not one this list returned."}' "$cases/intake-invalid-cursor.body" >/dev/null
jq -e '. == {error:"internal_error", message:"invalid input syntax for type uuid: \"not-a-uuid\""}' "$cases/intake-invalid-id.body" >/dev/null
cmp "$cases/intake-invalid-cursor.body" "$cases/intake-cursor-utf16-overflow.body"
cmp "$cases/intake-not-routed.body" "$cases/intake-unhyphenated-id.body"
jq -e '. == {error:"invalid_request", message:"cursor: Too big: expected string to have <=200 characters"}' "$cases/intake-cursor-too-long.body" >/dev/null
jq -e '[.skipped[] | [.routeId, .count, .latest.title]] == [
    ["2",1,"Lower array-index key"], ["10",1,"Array-index rule sorted first"],
    ["group-b",1,"Newest group by first appearance"], ["group-a",3,"Newest by UUID tiebreak"],
    ["group-c",505,"Skip 1505"]]' "$cases/intake-skipped.body" >/dev/null
jq -e '[.skipped[] | [.routeId, .count, .latest.title]] == [["group-a",1,"Hidden project"]]' "$cases/intake-skipped-other-project.body" >/dev/null
jq -e '.skipped == []' "$cases/intake-skipped-empty-project.body" >/dev/null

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
