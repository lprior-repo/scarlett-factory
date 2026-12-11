#!/usr/bin/env bash
# Run against the warmed, loopback-only Factory parity lab.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'Usage: %s LAB RUST_ANYTHING CANDIDATE\n' "$0" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
    ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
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
proof=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-route-reorder-replay.XXXXXX")
recording=$proof/http
mkdir -- "$recording"
printf 'Intake rule reorder replay: %s\n' "$proof"
export TZ=UTC
unset SCARLETT_PARITY_NATIVE_ONLY FACTORY_INTAKE_EVALUATOR
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
project=e3100000-0000-4000-8000-000000000001
route_prefix=e3140000-0000-4000-8000-00000000000
a=${route_prefix}1 b=${route_prefix}2 c=${route_prefix}3 d=${route_prefix}4 e=${route_prefix}5
path=/web/factory/projects/$project/intake-routes/reorder
port=4127
base=http://127.0.0.1:$port

psql_local() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
reset() {
    psql_local -c "DELETE FROM audit_events WHERE factory_project_id = '$project' AND action = 'factory.intake_route.reordered'"
    psql_local -f "$source_dir/factory-intake-order-fixtures.sql"
    psql_local <<SQL
UPDATE factory_intake_routes
SET id = ('$route_prefix' || (position + 1)::text)::uuid,
    position = 20 + CASE position WHEN 1 THEN 3 WHEN 2 THEN 1 WHEN 3 THEN 2 ELSE position END,
    updated_by = 'fixture',
    on_events = CASE WHEN position = 1 THEN '["work_item.opened"]'::jsonb ELSE on_events END
WHERE org_id = 'local' AND factory_project_id = '$project';
UPDATE factory_intake_route_locks
SET intake_order = '["alpha","work","new","zebra"]'::jsonb, intake_order_origin = NULL
WHERE org_id = 'local' AND factory_project_id = '$project';
SQL
}
server=
stop_server() {
    if [[ -n $server ]]; then
        kill -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
cleanup() { stop_server; reset; }
trap cleanup EXIT

jq -cn --arg path "$path" --arg a "$a" --arg b "$b" --arg c "$c" '
    def request($name; $path; $body): {name:$name, method:"POST", path:$path, body:$body};
    def reorder($name; $data): request($name; $path; ($data|tojson));
    def ids($count): [range($count) | tostring | ("000000000000" + .)[-12:] | "e3150000-0000-4000-8000-" + .];
    request("invalid-project-before-body"; "/web/factory/projects/missing/intake-routes/reorder"; "{bad"),
    request("other-org-before-body"; "/web/factory/projects/e3100000-0000-4000-8000-000000000008/intake-routes/reorder"; "{bad"),
    request("bad-json"; $path; "{bad"),
    reorder("non-object"; null),
    reorder("missing-ids"; {}),
    reorder("mixed-issues"; {z:1,boardKey:"",ids:[false,"bad"],"4":0}),
    reorder("empty-list"; {ids:[]}),
    reorder("duplicate"; {boardKey:"work",ids:[$a,$a]}),
    reorder("invalid-duplicates"; {ids:["bad","bad"]}),
    reorder("scoped-stale"; {boardKey:"work",ids:[$a,$c]}),
    reorder("project-stale"; {ids:[$a,$b]}),
    reorder("case-sensitive-identity"; {boardKey:"work",ids:[($a|ascii_upcase),$b]}),
    reorder("scoped-unchanged"; {boardKey:"work",ids:[$a,$b]}),
    reorder("unicode-at-limit"; {boardKey:("😀"*128),ids:[$a]}),
    reorder("unicode-over-limit"; {boardKey:("😀"*129),ids:[$a]}),
    reorder("board-at-limit"; {boardKey:"work",ids:ids(100)}),
    reorder("board-over-limit"; {boardKey:"work",ids:ids(101)}),
    reorder("project-at-limit"; {ids:ids(10000)}),
    reorder("project-over-limit"; {ids:ids(10001)})
' > "$proof/inputs.jsonl"

reset
"$recorder" app record "$recording" --name factory-intake-route-reorder --http --no-traps \
    --inputs "$proof/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases/http
jq -e '.canEdit and ([.intakeRoutes[].position] == [20,23])' "$cases/scoped-unchanged.body" >/dev/null
for name in scoped-stale project-stale case-sensitive-identity unicode-at-limit board-at-limit project-at-limit; do
    jq -e '.error == "intake_route_set_mismatch"' "$cases/$name.body" >/dev/null
done
jq -e '.message == "ids: A board has at most 100 intake rules."' "$cases/board-over-limit.body" >/dev/null
jq -e '.message == "ids: Too big: expected array to have <=10000 items"' "$cases/project-over-limit.body" >/dev/null
reset
"$recorder" app replay "$recording" --build "$native" --json > "$recording/native.json" || {
    cat "$recording/native.json" >&2
    exit 1
}
total=$(jq -s length "$proof/inputs.jsonl")
jq -e --argjson total "$total" '.total == $total and .passed == .total and .fallback.names == []' \
    "$recording/native.json" >/dev/null
printf 'PASS intake rule reorder: %s HTTP cases, zero fallback\n' "$total"

serve() {
    local log=$1
    shift
    PORT=$port setsid "$@" > "$log" 2>&1 &
    server=$!
    for ((i=0; i<200; i++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        if ! kill -0 "$server" 2>/dev/null; then break; fi
        sleep .1
    done
    cat "$log" >&2
    return 1
}
request() {
    local expected=$1 data=$2 file=$3 code
    code=$(curl -sS --max-time 15 -o "$file" -w '%{http_code}' -X POST \
        -H 'Content-Type: application/json' -H "Origin: $base" -H 'User-Agent: IntakeReorderParity/1.0' \
        --data "$data" "$base$path")
    if [[ $code != "$expected" ]]; then printf '%s: expected %s, got %s\n' "$file" "$expected" "$code"; cat "$file"; return 1; fi
}
route_snapshot() {
    psql_local -c "SELECT COALESCE(jsonb_agg(to_jsonb(r) ORDER BY r.position),'[]')
FROM (SELECT id, board_key, name, position, revision, updated_by, updated_at FROM factory_intake_routes
WHERE org_id = 'local' AND factory_project_id = '$project') r"
}
lock_snapshot() {
    psql_local -c "SELECT jsonb_build_object('order',intake_order,'origin',intake_order_origin,'evaluator',intake_evaluator)
FROM factory_intake_route_locks WHERE org_id = 'local' AND factory_project_id = '$project'"
}
audit_snapshot() {
    psql_local -c "SELECT COALESCE(jsonb_agg((to_jsonb(a) - 'occurred_at' - 'id') ORDER BY a.occurred_at, a.id),'[]')
FROM (SELECT id, actor_id, actor_type, targets, context, metadata, occurred_at FROM audit_events
WHERE org_id = 'local' AND factory_project_id = '$project' AND action = 'factory.intake_route.reordered') a" \
        | jq -S .
}
normalize_response() {
    jq -S 'if has("intakeRoutes") then .intakeRoutes |= map(if .revision > 1 then .updatedAt = "changed" else . end) else . end' "$1"
}
normalize_snapshot() {
    jq -S 'map(if .revision > 1 then .updated_at = "changed" else . end)' "$1"
}
exercise() {
    local dir=$1
    mkdir -- "$dir"
    route_snapshot > "$dir/before.raw"
    lock_snapshot > "$dir/lock-before.json"
    request 409 "{\"boardKey\":\"work\",\"ids\":[\"$a\",\"$c\"]}" "$dir/stale.raw"
    route_snapshot > "$dir/stale-db.raw"
    lock_snapshot > "$dir/lock-stale.json"
    diff -u -- "$dir/before.raw" "$dir/stale-db.raw"
    diff -u -- "$dir/lock-before.json" "$dir/lock-stale.json"
    request 200 "{\"boardKey\":\"work\",\"ids\":[\"$b\",\"$a\"]}" "$dir/swap.raw"
    route_snapshot > "$dir/swap-db.raw"
    lock_snapshot > "$dir/lock-swap.json"
    request 200 "{\"boardKey\":\"work\",\"ids\":[\"$b\",\"$a\"]}" "$dir/no-op.raw"
    route_snapshot > "$dir/no-op-db.raw"
    diff -u -- "$dir/swap-db.raw" "$dir/no-op-db.raw"
    diff -u -- "$dir/swap.raw" "$dir/no-op.raw"
    psql_local -c "UPDATE factory_intake_route_locks SET intake_order_origin = 'explicit', intake_order = '[\"new\",\"work\",\"alpha\",\"zebra\"]' WHERE org_id = 'local' AND factory_project_id = '$project'"
    request 200 "{\"ids\":[\"$d\",\"$a\",\"$c\",\"$e\",\"$b\"]}" "$dir/project.raw"
    route_snapshot > "$dir/project-db.raw"
    lock_snapshot > "$dir/lock-project.json"
    audit_snapshot > "$dir/audit.json"
    for case in stale swap no-op project; do normalize_response "$dir/$case.raw" > "$dir/$case.json"; done
    for case in swap project; do normalize_snapshot "$dir/$case-db.raw" > "$dir/$case-db.json"; done
}
reset
serve "$proof/original.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
exercise "$proof/original"
stop_server
reset
serve "$proof/native.log" "$native"
exercise "$proof/native"
stop_server
for name in stale swap no-op project swap-db project-db lock-swap lock-project audit; do
    diff -u -- "$proof/original/$name.json" "$proof/native/$name.json"
done
jq -e --arg a "$a" --arg b "$b" --arg c "$c" --arg d "$d" --arg e "$e" '
    map([.id,.position,.revision,.updated_by]) == [[$b,20,2,"local"],[$c,21,1,"fixture"],[$d,22,1,"fixture"],[$a,23,2,"local"],[$e,24,1,"fixture"]]
    and all(.[]; (.revision == 1) == (.updated_at | startswith("2026-01-01")))' "$proof/native/swap-db.raw" >/dev/null
jq -e --arg a "$a" --arg b "$b" --arg c "$c" --arg d "$d" --arg e "$e" '
    map([.id,.position,.revision,.updated_by]) == [[$d,0,2,"local"],[$a,1,3,"local"],[$c,2,2,"local"],[$e,3,2,"local"],[$b,4,3,"local"]]' "$proof/native/project-db.raw" >/dev/null
jq -e '.order == null and .origin == null and .evaluator == "intake-order"' "$proof/native/lock-swap.json" >/dev/null
jq -e '.order == ["new","work","alpha","zebra"] and .origin == "explicit" and .evaluator == "intake-order"' "$proof/native/lock-project.json" >/dev/null
jq -e --arg a "$a" --arg b "$b" --arg c "$c" --arg d "$d" --arg e "$e" '
    all(.[]; .actor_id == "local" and .actor_type == "human" and .context.userAgent == "IntakeReorderParity/1.0"
        and all(.targets[]; .type == "intake_route"))
    and map(.targets | map(.id)) == [[$b,$a],[$b,$a],[$d,$a,$c,$e,$b]]' "$proof/native/audit.json" >/dev/null
printf 'PASS PostgreSQL sparse slots, dense project order, no-op revisions, derived and explicit order, and audit effects\n'
