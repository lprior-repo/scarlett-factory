#!/usr/bin/env bash
# Verify conditional rule deletion on a disposable loopback-only Factory instance.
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
proof=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-route-delete-replay.XXXXXX")
printf 'Intake rule delete replay: %s\n' "$proof"
export TZ=UTC
unset SCARLETT_PARITY_NATIVE_ONLY FACTORY_INTAKE_EVALUATOR
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
prefix=e3100000-0000-4000-8000-00000000000
project=${prefix}1 legacy=${prefix}2 cold=${prefix}3 foreign=${prefix}8
rule_prefix=e3180000-0000-4000-8000-
remove=${rule_prefix}100000000001 edit=${rule_prefix}100000000000
retired=${rule_prefix}200000000004 absent=${rule_prefix}900000000000
root=/web/factory/projects
path=$root/$project/intake-routes
base=http://127.0.0.1:4128
server=
psql_local() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop_server() {
    if [[ -n $server ]]; then
        kill -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
reset() {
    psql_local -c "DELETE FROM audit_events WHERE factory_project_id LIKE 'e3100000-%' AND action IN ('factory.intake_route.deleted','factory.intake_route.updated')"
    psql_local -f "$source_dir/factory-intake-order-fixtures.sql"
}
cleanup() { stop_server; reset; }
trap cleanup EXIT
prepare() {
    reset
    psql_local <<SQL
UPDATE factory_intake_routes SET id = ('$rule_prefix' || right(factory_project_id,1) || lpad(position::text,11,'0'))::uuid,
    position = (position + 1) * 10, updated_by='fixture'
WHERE factory_project_id LIKE 'e3100000-%';
UPDATE factory_intake_routes SET revision=7 WHERE id='$remove';
UPDATE factory_intake_route_locks SET intake_order='["alpha","work","new","zebra"]', intake_order_origin=NULL
WHERE factory_project_id='$project';
UPDATE factory_intake_route_locks SET intake_order='["review","work"]', intake_order_origin='explicit'
WHERE factory_project_id='$legacy';
SQL
}

jq -cn --arg path "$path" --arg url "$path/$remove" --arg root "$root" --arg cold "$cold" \
    --arg other "$legacy" --arg foreign "$foreign" --arg id "$remove" --arg absent "$absent" '
    def del($name; $url): {name:$name, method:"DELETE", path:$url};
    def revision($name; $query): del($name; $url + "?" + $query);
    del("project-before-uuid-and-query"; $root+"/bad/intake-routes/bad"),
    del("foreign-project"; $root+"/"+$foreign+"/intake-routes/"+$id),
    del("uuid-before-query"; $path+"/not-a-uuid"),
    del("missing-query"; $url),
    revision("empty-revision"; "expectedRevision="),
    revision("bare-revision"; "expectedRevision"),
    revision("non-numeric"; "expectedRevision=seven"),
    revision("literal-percent"; "expectedRevision=%"),
    revision("invalid-utf8"; "expectedRevision=%FF"),
    revision("fraction"; "expectedRevision=7.5"),
    revision("above-safe-integer"; "expectedRevision=9007199254740992"),
    revision("below-safe-integer"; "expectedRevision=-9007199254740992"),
    revision("infinity"; "expectedRevision=Infinity"),
    revision("positive-sign-and-exponent"; "expectedRevision=%2B6e0"),
    revision("hex-and-js-whitespace"; "expectedRevision=%E3%80%800x6%EF%BB%BF"),
    revision("encoded-first-duplicate"; "%65xpectedRevision=6&expectedRevision=7"),
    revision("invalid-first-duplicate"; "expectedRevision=bad&expectedRevision=7"),
    revision("ignore-unrelated-malformed-query"; "bogus=%FF&expectedRevision=6"),
    del("id-case-within-project"; $path+"/"+($id|ascii_upcase)+"?expectedRevision=7"),
    del("same-id-other-project"; $root+"/"+$other+"/intake-routes/"+$id+"?expectedRevision=7"),
    del("query-before-missing-rule"; $path+"/"+$absent),
    del("cold-missing-rule"; $root+"/"+$cold+"/intake-routes/"+$absent+"?expectedRevision=1")
' > "$proof/inputs.jsonl"
recording=$proof/http
mkdir -- "$recording"
prepare
"$recorder" app record "$recording" --name factory-intake-route-delete --http --no-traps \
    --inputs "$proof/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
prepare
"$recorder" app replay "$recording" --build "$native" --json > "$proof/native.json" || {
    jq '{total,passed,fallback,failures}' "$proof/native.json" >&2
    exit 1
}
total=$(jq -s length "$proof/inputs.jsonl")
jq -e --argjson total "$total" '.total == $total and .passed == $total and .fallback.names == []' "$proof/native.json" >/dev/null
printf 'PASS intake rule delete refusals: %s HTTP cases, zero fallback\n' "$total"

serve() {
    local log=$1
    shift
    PORT=${base##*:} FACTORY_INTAKE_EVALUATOR=intake-order setsid "$@" > "$log" 2>&1 &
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
    local prefix=$1 expected=$2 method=$3 target=$4 status
    local headers=(-H 'User-Agent: IntakeRuleDeleteParity/1.0')
    shift 4
    if [[ $method != GET ]]; then headers+=(-H "Origin: $base"); fi
    status=$(curl -sS --max-time 15 -X "$method" "${headers[@]}" \
        -D "$prefix.headers" -o "$prefix.body" -w '%{http_code}' "$@" "$base$target")
    if [[ $status != "$expected" ]]; then
        printf '%s: expected %s, got %s\n' "$prefix" "$expected" "$status" >&2
        cat "$prefix.body" >&2
        return 1
    fi
    if [[ $status == 204 ]]; then
        [[ ! -s $prefix.body ]]
    fi
}
snapshot() {
    psql_local -c "SELECT jsonb_build_object(
        'rows', (SELECT jsonb_agg(to_jsonb(r) ORDER BY factory_project_id,position) FROM factory_intake_routes r
            WHERE org_id='local' AND factory_project_id IN ('$project','$legacy')),
        'orders', (SELECT jsonb_object_agg(factory_project_id,jsonb_build_array(intake_order,intake_order_origin,intake_evaluator))
            FROM factory_intake_route_locks WHERE org_id='local' AND factory_project_id IN ('$project','$legacy')),
        'audits', (SELECT coalesce(jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY factory_project_id,action), '[]'::jsonb)
            FROM audit_events a WHERE org_id='local' AND factory_project_id IN ('$project','$legacy')
            AND action IN ('factory.intake_route.deleted','factory.intake_route.updated')))"
}

# Hold the project lock until the delete has finished its preflight and tries to write.
late_conflict() {
    local dir=$1 locker fd attempt blocked=false pending
    mkfifo "$dir/lock.in"
    psql_local < "$dir/lock.in" > "$dir/lock.out" 2>&1 & locker=$!
    exec {fd}> "$dir/lock.in"
    printf "SET idle_in_transaction_session_timeout='12s'; BEGIN;\nSELECT id FROM factory_intake_route_locks WHERE factory_project_id='%s' FOR UPDATE;\n" "$project" >&"$fd"
    for ((attempt=0; attempt<50; attempt++)); do
        [[ -s $dir/lock.out ]] && break
        sleep .1
    done
    [[ -s $dir/lock.out ]] || { cat "$dir/lock.out" >&2; return 1; }
    request "$dir/late-conflict" 409 DELETE "$path/$edit?expectedRevision=2" & pending=$!
    for ((attempt=0; attempt<50; attempt++)); do
        if [[ $(psql_local -c "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE wait_event_type='Lock' AND query ILIKE 'update%factory_intake_route_locks%')") == t ]]; then
            blocked=true
            break
        fi
        sleep .1
    done
    printf "UPDATE factory_intake_routes SET revision=3, name='Changed behind lock' WHERE id='%s'; COMMIT;\n%s\n" \
        "$edit" '\q' >&"$fd"
    exec {fd}>&-
    wait "$locker"
    wait "$pending"
    [[ $blocked == true ]] || { printf 'Delete did not wait for the project lock.\n' >&2; return 1; }
    jq -e '.error == "revision_mismatch" and (.message | contains("Changed behind lock"))' "$dir/late-conflict.body" >/dev/null
    request "$dir/latest" 200 GET "$path/$edit"
    jq -e '.intakeRoute | .name == "Changed behind lock" and .revision == 3' "$dir/latest.body" >/dev/null
}
exercise() {
    local dir=$1
    mkdir -- "$dir"
    snapshot > "$dir/before.json"
    request "$dir/cold" 404 DELETE "$root/$cold/intake-routes/$absent?expectedRevision=1"
    [[ $(psql_local -c "SELECT count(*) FROM factory_intake_route_locks WHERE factory_project_id='$cold'") == 0 ]]
    request "$dir/stale" 409 DELETE "$path/$remove?expectedRevision=6"
    snapshot > "$dir/after-refusals.json"
    cmp -- "$dir/before.json" "$dir/after-refusals.json"
    request "$dir/deleted" 204 DELETE "$path/$remove?expectedRevision=%E3%80%800x7&expectedRevision=6"
    request "$dir/missing" 404 GET "$path/$remove"
    request "$dir/repeat" 404 DELETE "$path/$remove?expectedRevision=7"
    request "$dir/retired" 204 DELETE "$root/$legacy/intake-routes/$retired?expectedRevision=1"
    snapshot > "$dir/deleted.json"
    jq -e --arg project "$project" --arg legacy "$legacy" --arg removed "$remove" --arg retired "$retired" \
        --slurpfile before "$dir/before.json" '
        .rows == ($before[0].rows | map(select(.id != $removed and .id != $retired))) and
        .orders[$project] == [null,null,"intake-order"] and .orders[$legacy] == $before[0].orders[$legacy] and
        (.audits|length) == 2 and all(.audits[]; .action == "factory.intake_route.deleted" and .actor_id == "local"
            and .context.userAgent == "IntakeRuleDeleteParity/1.0" and (.targets[0] as $t | $t.type == "intake_route"
            and (if .factory_project_id == $project then $t.id == $removed and $t.name == "Work PR fallback"
                else $t.id == $retired and $t.name == "Retired join" end)))' "$dir/deleted.json" >/dev/null
    # A successful edit invalidates the older delete and must not let it remove or audit the new version.
    request "$dir/changed" 200 PATCH "$path/$edit" -H 'Content-Type: application/json' \
        --data '{"name":"Saved before delete","expectedRevision":1}'
    request "$dir/conflict" 409 DELETE "$path/$edit?expectedRevision=1"
    jq -e '.error == "revision_mismatch" and (.message | contains("Saved before delete"))' "$dir/conflict.body" >/dev/null
    request "$dir/preserved" 200 GET "$path/$edit"
    jq -e '.intakeRoute | .name == "Saved before delete" and .revision == 2' "$dir/preserved.body" >/dev/null
    late_conflict "$dir"
    [[ $(psql_local -c "SELECT count(*) FROM audit_events WHERE factory_project_id='$project' AND action='factory.intake_route.deleted'") == 1 ]]
}
prepare
serve "$proof/original.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
exercise "$proof/original"
stop_server
prepare
serve "$proof/native.log" "$native"
exercise "$proof/native"
stop_server
for artifact in deleted.json cold.body stale.body missing.body repeat.body conflict.body late-conflict.body; do
    diff -u -- "$proof/original/$artifact" "$proof/native/$artifact"
done
printf 'PASS PostgreSQL cold missing rule, sparse slots, cache invalidation, saved order, late revision conflict, and deletion audit\n'
