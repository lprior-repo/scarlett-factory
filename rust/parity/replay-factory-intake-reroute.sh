#!/usr/bin/env bash
# Compare Factory's preview against the original without moving anything.
set -euo pipefail
if (($# != 3)); then
    printf 'Usage: %s LAB RUST_ANYTHING CANDIDATE\n' "$0" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
    ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
    printf 'A disposable Factory parity database is required.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'The parity runner requires a loopback-only network namespace.\n' >&2
        exit 2
    fi
done </proc/net/dev
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
proof=$(mktemp -d "$lab/factory-intake-reroute-replay.XXXXXX")
printf 'Intake reroute replay: %s\n' "$proof"
export TZ=UTC
unset FACTORY_INTAKE_EVALUATOR SCARLETT_PARITY_NATIVE_ONLY
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

sql() { psql "$DATABASE_URL" -XAtq -F $'\t' -v ON_ERROR_STOP=1 "$@"; }
reset() { sql -f "$source_dir/factory-intake-order-fixtures.sql"; }
prepare() { reset; sql -f "$source_dir/factory-intake-reroute-fixtures.sql"; }
trap reset EXIT

jq -cn '
    def preview($name;$id): {name:$name,method:"GET",path:("/web/factory/projects/e3100000-0000-4000-8000-00000000000"+$id+"/intake-routes/reroute")};
    preview("project-evaluator";"1"), preview("owned-review";"2"), preview("cold";"3"),
    preview("retained-review";"5"), preview("retired-empty";"6"), preview("foreign";"8"), preview("missing";"9")
' > "$proof/preview.jsonl"

unchanged_state() {
    sql <<'SQL'
SELECT 'board_item', to_jsonb(b) FROM factory_board_items b WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'work_item', to_jsonb(w) FROM factory_work_items w WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'source', to_jsonb(s) FROM factory_work_item_sources s WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'audit', to_jsonb(a) FROM audit_events a WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SQL
}

bootstrap_state() {
    sql <<'SQL'
SELECT 'lock', to_jsonb(l) - 'id' - 'locked_at' FROM factory_intake_route_locks l
 WHERE factory_project_id LIKE 'e3100000-%' AND org_id = 'local' ORDER BY factory_project_id;
SELECT 'rule', to_jsonb(r) - 'id' - 'created_at' - 'updated_at' FROM factory_intake_routes r
 WHERE factory_project_id LIKE 'e3100000-%' AND org_id = 'local' ORDER BY factory_project_id, position;
SQL
}

record() {
    "$recorder" app record "$1" --name factory-intake-reroute --http --no-traps \
        --inputs "$2" --ready 'GET /health' --ready-timeout 30 -- npm --prefix "$lab" run dev
}

run_preview() {
    local label=$1 evaluator=$2 recording cases
    recording=$proof/$label
    mkdir -- "$recording"
    prepare
    unchanged_state > "$recording/before.tsv"
    FACTORY_INTAKE_EVALUATOR=$evaluator record "$recording" "$proof/preview.jsonl"
    cases=$recording/rust/app-cases/http
    if [[ $evaluator == route-list ]]; then
        jq -e '. == {total:3,moves:[{fromBoard:"alpha",toBoard:"work",count:1},
            {fromBoard:"zebra",toBoard:"new",count:1},{fromBoard:"work",toBoard:"new",count:1}]}' \
            "$cases/project-evaluator.body" >/dev/null
    else
        jq -e '. == {total:4,moves:[{fromBoard:"work",toBoard:"alpha",count:2},
            {fromBoard:"zebra",toBoard:"new",count:1},{fromBoard:"work",toBoard:"new",count:1}]}' \
            "$cases/project-evaluator.body" >/dev/null
    fi
    jq -es 'all(.[]; . == {total:1,moves:[{fromBoard:"review",toBoard:"work",count:1}]})' \
        "$cases/owned-review.body" "$cases/retained-review.body" >/dev/null
    jq -es 'all(.[]; . == {total:0,moves:[]})' "$cases/cold.body" "$cases/retired-empty.body" >/dev/null
    jq -es 'all(.[]; . == {error:"Project not found"})' "$cases/foreign.body" "$cases/missing.body" >/dev/null
    bootstrap_state > "$recording/original-bootstrap.tsv"
    local cold_order
    cold_order=$(sql -c "SELECT coalesce(intake_order::text, 'not saved') FROM factory_intake_route_locks
        WHERE org_id='local' AND factory_project_id='e3100000-0000-4000-8000-000000000003'")
    if [[ $evaluator == intake-order ]]; then
        [[ $cold_order == '["work"]' ]]
    else
        [[ $cold_order == 'not saved' ]]
    fi
    unchanged_state > "$recording/original.tsv"
    diff -u -- "$recording/before.tsv" "$recording/original.tsv"

    prepare
    unchanged_state > "$recording/native-before.tsv"
    FACTORY_INTAKE_EVALUATOR=$evaluator "$recorder" app replay "$recording" --build "$native" --json > "$recording/native.json" || {
        cat -- "$recording/native.json"
        return 1
    }
    jq -e '.total == 7 and .passed == .total and .fallback.names == []' "$recording/native.json" >/dev/null
    unchanged_state > "$recording/native.tsv"
    diff -u -- "$recording/native-before.tsv" "$recording/native.tsv"
    bootstrap_state > "$recording/native-bootstrap.tsv"
    diff -u -- "$recording/original-bootstrap.tsv" "$recording/native-bootstrap.tsv"
    printf 'PASS %s: 7 native previews, matching bootstrap and unchanged cards and audit\n' "$label"
}
run_preview project ''
run_preview forced-route-list route-list
run_preview forced-intake-order intake-order

# A safe refusal demonstrates that POST is still delegated, even though the path has a native GET.
mkdir -- "$proof/apply"
printf '%s\n' '{"name":"apply-missing-project","method":"POST","path":"/web/factory/projects/e3100000-0000-4000-8000-000000000009/intake-routes/reroute"}' > "$proof/apply.jsonl"
record "$proof/apply" "$proof/apply.jsonl"
"$recorder" app replay "$proof/apply" --build "$candidate" --json > "$proof/apply/native.json"
jq -e '.total == 1 and .passed == 1 and .fallback.names == ["apply-missing-project"]' "$proof/apply/native.json" >/dev/null
printf 'PASS reroute application remains delegated\n'
