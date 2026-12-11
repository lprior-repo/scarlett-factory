#!/usr/bin/env bash
# Differentially replay refusal-only Route again requests against the shipped and native handlers.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING NATIVE_CANDIDATE\n' "${0##*/}" >&2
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
        printf 'Run in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
proof=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-route-again.XXXXXX")
printf 'Intake Route again replay: %s\n' "$proof"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
export FACTORY_INTAKE_EVALUATOR=route-list
unset SCARLETT_PARITY_NATIVE_ONLY
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

project=e3100000-0000-4000-8000-000000000001
prefix=/web/factory/projects
base=http://127.0.0.1:43929
port=43929
pid=
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() {
    if [[ -n $pid ]]; then
        kill -TERM -- "-$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        kill -KILL -- "-$pid" 2>/dev/null || true
        pid=
    fi
}
reset() {
    sql <<'SQL'
DELETE FROM audit_events WHERE factory_project_id LIKE 'e3100000-%'
    AND action = 'factory.intake.routed_again';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'intake-route-again:e3180001-%';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (
    SELECT id::text FROM factory_rule_ingress WHERE identity LIKE 'intake-route-again:e3180001-%');
DELETE FROM factory_rule_ingress WHERE identity LIKE 'intake-route-again:e3180001-%';
DELETE FROM factory_board_versions WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_intake_decisions WHERE id::text LIKE 'e3180001-%';
SQL
    sql -f "$source_dir/factory-intake-order-fixtures.sql"
}
cleanup() { stop; reset; }
trap cleanup EXIT
prepare() {
    reset
    sql -f "$source_dir/factory-intake-reroute-fixtures.sql"
    sql -f "$source_dir/factory-intake-route-again-fixtures.sql"
}

jq -cn --arg project "$project" --arg prefix "$prefix" '
    def post($name;$path;$body): {name:$name,method:"POST",path:$path,body:$body};
    def decision($name;$id;$body): post($name;($prefix+"/"+$project+"/intake/not-routed/"+$id+"/route-again");$body);
    post("project-precedence";($prefix+"/bad/intake/not-routed/not-a-uuid/route-again");"{bad"),
    decision("invalid-decision";"not-a-uuid";"{bad"),
    decision("missing-decision";"e3180001-0000-4000-8000-000000000009";"{bad"),
    decision("wrong-outcome";"e3180001-0000-4000-8000-000000000002";"{bad"),
    decision("missing-arrival";"e3180001-0000-4000-8000-000000000003";"{bad"),
    decision("false-arrival-precedes-resolution";"e3180001-0000-4000-8000-000000000007";"{bad"),
    decision("resolved-decision";"e3180001-0000-4000-8000-000000000004";"{bad"),
    decision("wrong-project";"e3180001-0000-4000-8000-000000000005";"{bad"),
    decision("wrong-org";"e3180001-0000-4000-8000-000000000006";"{bad"),
    decision("explicit-rules-reject-arrival";"e3180001-0000-4000-8000-000000000001";"{bad")
' > "$proof/inputs.jsonl"

state() {
    sql <<'SQL'
SELECT jsonb_build_object(
    'decisions', (SELECT coalesce(jsonb_agg(to_jsonb(d) ORDER BY d.id), '[]')
        FROM factory_intake_decisions d WHERE d.id::text LIKE 'e3180001-%'),
    'cards', (SELECT coalesce(jsonb_agg(to_jsonb(b) ORDER BY b.id), '[]')
        FROM factory_board_items b WHERE b.factory_project_id LIKE 'e3100000-%'),
    'workItems', (SELECT coalesce(jsonb_agg(to_jsonb(w) ORDER BY w.id), '[]')
        FROM factory_work_items w WHERE w.factory_project_id LIKE 'e3100000-%'),
    'ingress', (SELECT coalesce(jsonb_agg(to_jsonb(i) ORDER BY i.id), '[]')
        FROM factory_rule_ingress i WHERE i.factory_project_id LIKE 'e3100000-%'),
    'evaluations', (SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY e.id), '[]')
        FROM factory_rule_evaluations e JOIN factory_rule_ingress i ON e.ingress_id = i.id::text
        WHERE i.factory_project_id LIKE 'e3100000-%'),
    'boardVersions', (SELECT coalesce(jsonb_agg(to_jsonb(v) ORDER BY v.id), '[]')
        FROM factory_board_versions v WHERE v.factory_project_id LIKE 'e3100000-%'),
    'audit', (SELECT coalesce(jsonb_agg(to_jsonb(a) ORDER BY a.id), '[]')
        FROM audit_events a WHERE a.factory_project_id LIKE 'e3100000-%'),
    'receipts', (SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY r.id), '[]')
        FROM factory_attention_receipts r WHERE r.source_id LIKE 'e3180001-%'),
    'deferred', (SELECT coalesce(jsonb_agg(to_jsonb(d) ORDER BY d.id), '[]')
        FROM factory_deferred_decisions d WHERE d.factory_project_id LIKE 'e3100000-%')
);
SQL
}

start() {
    local mode=$1
    if [[ $mode == original ]]; then
        setsid env PORT="$port" HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev > "$proof/$mode.log" 2>&1 &
    else
        setsid env PORT="$port" "$native" > "$proof/$mode.log" 2>&1 &
    fi
    pid=$!
    for ((attempt=0; attempt<150; attempt++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .2
    done
    cat "$proof/$mode.log" >&2
    return 1
}
request_all() {
    local mode=$1 name method path body code
    while IFS= read -r line; do
        name=$(jq -r .name <<<"$line")
        method=$(jq -r .method <<<"$line")
        path=$(jq -r .path <<<"$line")
        body=$(jq -r .body <<<"$line")
        code=$(curl -sS --max-time 10 -X "$method" -A 'IntakeRouteAgainParity/1.0' \
            -H "Origin: $base" -H 'Content-Type: application/json' \
            --data-binary "$body" -o "$proof/$mode.$name.body" -w '%{http_code}' "$base$path")
        printf '%s\n' "$code" > "$proof/$mode.$name.status"
    done < "$proof/inputs.jsonl"
}

prepare
mkdir "$proof/recording"
"$recorder" app record "$proof/recording" --name factory-intake-route-again-refusals --http --no-traps \
    --inputs "$proof/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$proof/recording/rust/app-cases/http
jq -e '. == {error:"Project not found"}' "$cases/project-precedence.body" >/dev/null
for name in invalid-decision missing-decision wrong-outcome missing-arrival \
    false-arrival-precedes-resolution wrong-project wrong-org; do
    jq -e '. == {error:"intake_decision_not_found"}' "$cases/$name.body" >/dev/null
done
jq -e '. == {error:"intake_decision_resolved",message:"This item has been filed since."}' \
    "$cases/resolved-decision.body" >/dev/null
jq -e '. == {error:"intake_not_routed",message:"No board\u0027s intake rules match it (checked Alpha, Work renamed, New team, Zebra)."}' \
    "$cases/explicit-rules-reject-arrival.body" >/dev/null

"$recorder" app replay "$proof/recording" --build "$native" --json > "$proof/native-replay.json" || {
    cat "$proof/native-replay.json" >&2
    exit 1
}
jq -e '.total == 10 and .passed == .total and .fallback.names == []' "$proof/native-replay.json" >/dev/null

# Snapshot only after each server is healthy, so startup housekeeping cannot appear as route effects.
for mode in original native; do
    prepare
    start "$mode"
    state > "$proof/$mode.before.json"
    request_all "$mode"
    state > "$proof/$mode.after.json"
    stop
    diff -u -- "$proof/$mode.before.json" "$proof/$mode.after.json"
done
for case in project-precedence invalid-decision missing-decision wrong-outcome missing-arrival \
    false-arrival-precedes-resolution resolved-decision wrong-project wrong-org explicit-rules-reject-arrival; do
    cmp "$proof/original.$case.status" "$proof/native.$case.status"
    cmp "$proof/original.$case.body" "$proof/native.$case.body"
    cmp "$cases/$case.body" "$proof/original.$case.body"
done
cmp "$proof/original.before.json" "$proof/native.before.json"
printf 'PASS 10 refusal-only Route again cases, exact evaluator rejection, and unchanged decision/card/action/audit state; zero fallback\n'
