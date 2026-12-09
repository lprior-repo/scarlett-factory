#!/usr/bin/env bash
# Compare Factory's preview and direct placement effects against the original.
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
proof=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-reroute-replay.XXXXXX")
printf 'Intake reroute replay: %s\n' "$proof"
export TZ=UTC
unset FACTORY_INTAKE_EVALUATOR SCARLETT_PARITY_NATIVE_ONLY
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

sql() { psql "$DATABASE_URL" -XAtq -F $'\t' -v ON_ERROR_STOP=1 "$@"; }
reset() {
    sql <<'SQL'
DELETE FROM factory_attention_receipts WHERE id::text LIKE 'e3130004-%';
DELETE FROM factory_deferred_decisions WHERE id::text LIKE 'e3130003-%';
DELETE FROM factory_board_versions WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM audit_events WHERE factory_project_id LIKE 'e3100000-%' AND action = 'factory.intake_route.rerouted';
SQL
    sql -f "$source_dir/factory-intake-order-fixtures.sql"
}
prepare() { reset; sql -f "$source_dir/factory-intake-reroute-fixtures.sql"; }
prepare_apply() { prepare; sql -f "$source_dir/factory-intake-reroute-apply-fixtures.sql"; }
server=
listener=
stop_server() {
    if [[ -n $listener ]]; then
        kill "$listener" 2>/dev/null || true
        wait "$listener" 2>/dev/null || true
        listener=
    fi
    if [[ -n $server ]]; then
        kill -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
cleanup() { stop_server; reset; }
trap cleanup EXIT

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
        --inputs "$2" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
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
    jq -e '. == {error:"Project not found"}' "$cases/foreign.body" >/dev/null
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

mkdir -- "$proof/apply"
# Stateful successful POSTs are compared directly below; a second recording pass would see
# the moved cards and wildcard their counts. Record only repeatable results here.
jq -c 'select(.name | IN("cold","retired-empty","foreign","missing")) |
    .method="POST" | .name=("apply-"+.name)' "$proof/preview.jsonl" > "$proof/apply.jsonl"
prepare_apply
record "$proof/apply" "$proof/apply.jsonl"
prepare_apply
"$recorder" app replay "$proof/apply" --build "$native" --json > "$proof/apply/native.json" || {
    cat -- "$proof/apply/native.json"
    exit 1
}
jq -e '.total == 4 and .passed == .total and .fallback.names == []' "$proof/apply/native.json" >/dev/null
printf 'PASS 4 empty and refused reroute applies, zero fallback\n'

# Write requests in comparison mode still belong to the oracle; use a missing project.
mkdir -- "$proof/comparison"
grep -F '"name":"apply-missing"' "$proof/apply.jsonl" > "$proof/comparison.jsonl"
record "$proof/comparison" "$proof/comparison.jsonl"
env -u SCARLETT_PARITY_NATIVE_ONLY "$recorder" app replay "$proof/comparison" --build "$candidate" --timeout 180 --json > "$proof/comparison/native.json"
jq -e '.total == 1 and .passed == 1 and .fallback.names == ["apply-missing"]' "$proof/comparison/native.json" >/dev/null

base=http://127.0.0.1:4089
project=e3100000-0000-4000-8000-000000000001
root=/web/factory/projects
path="$root/$project/intake-routes/reroute"
stale=e3120000-0000-4000-8000-000000000011

serve() {
    local log=$1
    shift
    PORT=${base##*:} setsid "$@" > "$log" 2>&1 &
    server=$!
    for ((attempt=0; attempt<200; attempt++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        if ! kill -0 "$server" 2>/dev/null; then break; fi
        sleep .1
    done
    cat "$log" >&2
    return 1
}
request() {
    local prefix=$1 method=$2 target=$3 status
    local headers=(-H 'User-Agent: IntakeRerouteParity/1.0')
    [[ $method != POST ]] || headers+=(-H "Origin: $base")
    status=$(curl -sS --max-time 20 -X "$method" "${headers[@]}" \
        -D "$prefix.headers" -o "$prefix.body" -w '%{http_code}' "$base$target")
    if [[ $status != 200 ]]; then
        printf '%s: expected 200, got %s\n' "$prefix" "$status" >&2
        cat "$prefix.body" >&2
        return 1
    fi
}

late_conflict() {
    local dir=$1 locker fd blocked=false pending
    mkfifo "$dir/lock.in"
    sql < "$dir/lock.in" > "$dir/lock.out" 2>&1 & locker=$!
    exec {fd}> "$dir/lock.in"
    printf "SET idle_in_transaction_session_timeout='14s'; BEGIN;\nSELECT id FROM factory_board_items WHERE id='%s' FOR UPDATE;\n" \
        "$stale" >&"$fd"
    for ((attempt=0; attempt<50; attempt++)); do
        [[ -s $dir/lock.out ]] && break
        sleep .1
    done
    [[ -s $dir/lock.out ]] || { cat "$dir/lock.out" >&2; return 1; }
    request "$dir/late-conflict" POST "$path" & pending=$!
    for ((attempt=0; attempt<60; attempt++)); do
        if [[ $(sql -c "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE wait_event_type='Lock'
            AND query ILIKE '%factory_board_items%for update%')") == t ]]; then
            blocked=true
            break
        fi
        sleep .1
    done
    # The competing write must also touch the delta watermark the original's list cache reads.
    printf "UPDATE factory_board_items SET revision=revision+1,stages='[\"done\"]',updated_at=clock_timestamp(),changed_at=clock_timestamp() WHERE id='%s'; COMMIT;\n%s\n" \
        "$stale" '\q' >&"$fd"
    exec {fd}>&-
    wait "$locker"
    wait "$pending"
    [[ $blocked == true ]] || { printf 'Reroute did not wait for the card lock.\n' >&2; return 1; }
    jq -e '. == {moved:3,skipped:1}' "$dir/late-conflict.body" >/dev/null
}

source_state() {
    sql <<'SQL'
SELECT 'work', to_jsonb(w) FROM factory_work_items w WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'source', to_jsonb(s) FROM factory_work_item_sources s WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SQL
}
apply_state() {
    sql <<'SQL'
SELECT 'cards', jsonb_agg(to_jsonb(b)-'updated_at'-'changed_at' ORDER BY id) FROM factory_board_items b
 WHERE factory_project_id LIKE 'e3100000-%';
SELECT 'decisions', jsonb_agg(to_jsonb(d)-'updated_at'-'completed_at' ORDER BY id) FROM factory_deferred_decisions d
 WHERE id::text LIKE 'e3130003-%';
SELECT 'receipts', jsonb_agg(to_jsonb(r) ORDER BY id) FROM factory_attention_receipts r WHERE id::text LIKE 'e3130004-%';
SELECT 'audit', jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY occurred_at,xmin::text::bigint) FROM audit_events a
 WHERE factory_project_id LIKE 'e3100000-%' AND action = 'factory.intake_route.rerouted';
SQL
}

exercise() {
    local dir=$1 follow=$2
    source_state > "$dir/sources-before.tsv"
    if [[ $follow == yes ]]; then
        curl -NsS --max-time 20 "$base$root/$project/feed-events" > "$dir/feed" 2>"$dir/feed.log" & listener=$!
        for ((attempt=0; attempt<50; attempt++)); do
            grep -qx ': ping' "$dir/feed" && break
            sleep .1
        done
        grep -qx ': ping' "$dir/feed"
    fi
    late_conflict "$dir"
    if [[ $follow == yes ]]; then
        for ((attempt=0; attempt<50; attempt++)); do
            grep -qx 'event: feed' "$dir/feed" && break
            sleep .1
        done
        grep -qx 'event: feed' "$dir/feed"
    fi
    request "$dir/preview" GET "$path"
    jq -e '. == {total:0,moves:[]}' "$dir/preview.body" >/dev/null || { cat "$dir/preview.body" >&2; return 1; }
    local version
    version=$(sql -c "SELECT version FROM factory_board_versions WHERE factory_project_id='$project'")
    [[ -n $version && $version != before ]]
    request "$dir/repeat" POST "$path"
    jq -e '. == {moved:0,skipped:0}' "$dir/repeat.body" >/dev/null
    [[ $(sql -c "SELECT version FROM factory_board_versions WHERE factory_project_id='$project'") == "$version" ]]
    for id in 2 5; do
        request "$dir/review-$id" POST "$root/${project%1}$id/intake-routes/reroute"
        jq -e '. == {moved:1,skipped:0}' "$dir/review-$id.body" >/dev/null
    done
    source_state > "$dir/sources-after.tsv"
    cmp -- "$dir/sources-before.tsv" "$dir/sources-after.tsv"
    sql > "$dir/invariants" <<'SQL'
SELECT board = 'new' AND stages = '["landing"]' AND revision = 8
    AND changed_at = '2099-01-03T00:00:00.001Z' AND stage_history =
    '[{"stage":"landing","enteredAt":"2026-01-01T00:00:00.000Z","by":"fixture"}]'
FROM factory_board_items WHERE id = 'e3120000-0000-4000-8000-000000000002';
SELECT board IS NULL AND stages = '["done"]'
FROM factory_board_items WHERE id = 'e3120000-0000-4000-8000-000000000011';
SELECT count(*) = 2 AND bool_and(board = 'work' AND stages = '["landing"]'
    AND stage_history->0->>'stage' = 'intake' AND stage_history->0->>'exitedBy' = 'local'
    AND stage_history->1->>'stage' = 'landing' AND stage_history->1->>'by' = 'local'
    AND (stage_history->0->>'exitedAt')::timestamptz = updated_at
    AND (stage_history->1->>'enteredAt')::timestamptz = updated_at)
FROM factory_board_items WHERE id IN ('e3120000-0000-4000-8000-000000000204','e3120000-0000-4000-8000-000000000205');
SELECT status = 'superseded' AND completed_at = updated_at AND updated_at > '2026-01-03'
FROM factory_deferred_decisions WHERE id = 'e3130003-0000-4000-8000-000000000001';
SELECT status = 'superseded' AND completed_at = '2026-01-04' AND updated_at > '2026-01-03'
FROM factory_deferred_decisions WHERE id = 'e3130003-0000-4000-8000-000000000002';
SELECT string_agg(status,',' ORDER BY id) = 'queued,proposed,proposed,proposed'
FROM factory_deferred_decisions WHERE id::text BETWEEN 'e3130003-0000-4000-8000-000000000003' AND 'e3130003-0000-4000-8000-000000000006';
SELECT string_agg(right(id::text,1),'' ORDER BY id) = '346789' FROM factory_attention_receipts WHERE id::text LIKE 'e3130004-%';
SELECT string_agg((version <> 'before')::int::text,'' ORDER BY factory_project_id) = '1110'
FROM factory_board_versions WHERE id::text LIKE 'e3130002-%';
SQL
    if [[ $(paste -sd '' "$dir/invariants") != tttttttt ]]; then
        cat "$dir/invariants" >&2
        sql -c "SELECT id,board,stages,revision,changed_at,stage_history FROM factory_board_items
            WHERE id IN ('e3120000-0000-4000-8000-000000000002','e3120000-0000-4000-8000-000000000011',
                'e3120000-0000-4000-8000-000000000204','e3120000-0000-4000-8000-000000000205')
            ORDER BY id" >&2
        return 1
    fi
    apply_state | jq -Rc '
        capture("^(?<kind>[^\\t]+)\\t(?<state>.+)$") | .state |= fromjson |
        if .kind == "cards" then .state |= map(.stage_history |= map(
            if .enteredAt != "2026-01-01T00:00:00.000Z" then .enteredAt = "<written>" else . end |
            if has("exitedAt") then .exitedAt = "<written>" else . end)) else . end
    ' > "$dir/applied.jsonl"
    jq -es '
        first(.[] | select(.kind == "audit")).state as $events |
        ($events|length) == 4 and all($events[]; .actor_id == "local" and .context.userAgent == "IntakeRerouteParity/1.0") and
        ($events[0].targets | map(.id)) == ["e3130000-0000-4000-8000-100000000002","e3130000-0000-4000-8000-100000000001"] and
        ($events[0].metadata | .moved == 3 and .skipped == 1 and .moves == [
            {fromBoard:"work",toBoard:"alpha",count:2},{fromBoard:"zebra",toBoard:"new",count:1},
            {fromBoard:"work",toBoard:"new",count:1}]) and
        ($events[1] | .targets == [] and (.metadata|.moved == 0 and .skipped == 0 and .moves == []))
    ' "$dir/applied.jsonl" >/dev/null
}

for mode in original native; do
    prepare_apply
    dir=$proof/live-$mode
    mkdir -- "$dir"
    if [[ $mode == original ]]; then
        serve "$dir/server.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
        exercise "$dir" no
    else
        serve "$dir/server.log" "$native"
        exercise "$dir" yes
    fi
    stop_server
done
diff -u -- "$proof/live-original/applied.jsonl" "$proof/live-native/applied.jsonl"
printf 'PASS reroute placement, late conflict, decision and receipt state, audit, board versions, and native feed\n'
