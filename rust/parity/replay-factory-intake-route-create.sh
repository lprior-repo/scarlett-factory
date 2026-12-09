#!/usr/bin/env bash
# Compare intake creation refusals, ordering, and writes against the patched original.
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
proof=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-route-create-replay.XXXXXX")
printf 'Intake rule create replay: %s\n' "$proof"
export TZ=UTC
unset SCARLETT_PARITY_NATIVE_ONLY FACTORY_INTAKE_EVALUATOR
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
prefix=e3100000-0000-4000-8000-00000000000
project=${prefix}1 legacy=${prefix}2 cold=${prefix}3 capped=${prefix}4 foreign=${prefix}8
root=/web/factory/projects
path=$root/$project/intake-routes
base=http://127.0.0.1:4128
server=
psql_local() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
reset() {
    psql_local -c "DELETE FROM audit_events WHERE factory_project_id LIKE 'e3100000-%' AND action='factory.intake_route.created'"
    psql_local -f "$source_dir/factory-intake-order-fixtures.sql"
}
prepare() {
    reset
    psql_local <<SQL
UPDATE factory_intake_routes SET id = ('e3170000-0000-4000-8000-' || right(factory_project_id,1) || lpad(position::text,11,'0'))::uuid,
    updated_by='fixture' WHERE factory_project_id LIKE 'e3100000-%';
INSERT INTO factory_intake_routes (id, org_id, factory_project_id, name, enabled, position, board_key,
    revision, created_by, updated_by, created_at, updated_at)
SELECT ('e3170000-0000-4000-8000-4' || lpad(n::text,11,'0'))::uuid, 'local', '$capped', 'Cap fixture ' || n,
    false, n, 'custom', 1, 'fixture', 'fixture', '2026-01-01', '2026-01-01'
FROM generate_series(1,99) n;
UPDATE factory_intake_route_locks SET intake_order = '["alpha","work","new","zebra"]', intake_order_origin = NULL
WHERE factory_project_id = '$project' AND org_id = 'local';
SQL
}
stop_server() {
    if [[ -n $server ]]; then
        kill -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
cleanup() { stop_server; reset; }
trap cleanup EXIT

jq -cn --arg path "$path" --arg root "$root" --arg cold "$cold" --arg capped "$capped" --arg foreign "$foreign" '
    def post($name; $url; $body): {name:$name, method:"POST", path:$url, body:$body};
    def at($name; $url; $value): post($name; $url; ($value|tojson));
    def create($name; $value): at($name; $path; $value);
    def rule($fields): {name:"New rule",target:{boardKey:"work"}}+$fields;
    def group($members): {operator:"AND",conditions:$members};
    def leaf($field; $value): {field:$field,operator:"equals",value:$value};
    post("project-before-body"; $root+"/invalid/intake-routes"; "{bad"),
    at("other-org"; $root+"/"+$foreign+"/intake-routes"; rule({})),
    post("invalid-json"; $path; "{bad"),
    create("non-object"; []),
    create("required-name-and-target"; {enabled:"yes",extra:2}),
    create("strict-body-shape"; rule({expectedRevision:1,rogue:true})),
    create("blank-name"; rule({name:"　 \u0009 "})),
    create("long-name"; rule({name:("😀"*121)})),
    create("invalid-identifier"; rule({target:{boardKey:"Work Board"}})),
    create("strict-target"; rule({target:{boardKey:"work",phaseKey:2,rogue:true}})),
    create("invalid-nested-value"; rule({when:group([leaf("item.title"; {nested:true})])})),
    create("empty-group"; rule({when:group([])})),
    create("missing-group"; rule({when:{operator:"AND"}})),
    create("boolean-flags-are-true-only"; rule({pullRequestOpenedMovesOnly:false,outsiderPullRequestsGated:null})),
    create("empty-events"; rule({on:[]})),
    create("duplicate-event"; rule({on:["work_item.opened","work_item.opened"]})),
    create("activity-event"; rule({on:["work_item.comment_added"]})),
    create("unknown-event"; rule({on:["factory.unknown"]})),
    create("join-before-board-lookup"; rule({target:{boardKey:"missing",joinClosedIssue:true}})),
    create("missing-owner"; rule({target:{boardKey:"missing"}})),
    create("arrival-move-before-destination-lookup"; rule({target:{boardKey:"work",moveToBoardKey:"missing"}})),
    create("missing-move-destination"; rule({target:{boardKey:"work",moveToBoardKey:"missing"},on:["pull_request.opened"],pullRequestOpenedMovesOnly:true})),
    create("unknown-phase"; rule({target:{boardKey:"work",phaseKey:"nonexistent"}})),
    create("terminal-does-not-file"; rule({target:{boardKey:"new",phaseKey:"done"},on:["pull_request.opened"]})),
    create("legacy-still-files-with-flag"; rule({target:{boardKey:"new",phaseKey:"done"},on:["work_item.created","pull_request.opened"],pullRequestOpenedMovesOnly:true})),
    create("event-reason-on-update"; rule({on:["work_item.updated"],when:group([leaf("event.reason"; "completed")])})),
    at("event-facts-before-cold-bootstrap"; $root+"/"+$cold+"/intake-routes"; rule({when:group([leaf("event.type"; "work_item.updated")])})),
    at("capped-board"; $root+"/"+$capped+"/intake-routes"; rule({target:{boardKey:"custom"}}))
' > "$proof/inputs.jsonl"
prepare_refusals() {
    prepare
    psql_local -c "INSERT INTO factory_intake_routes (id,org_id,factory_project_id,name,enabled,position,board_key,revision,created_by,updated_by,created_at,updated_at)
      VALUES ('e3170000-0000-4000-8000-400000000100','local','$capped','Last rule',false,100,'custom',1,'fixture','fixture','2026-01-01','2026-01-01')"
}
prepare_refusals
recording=$proof/http
mkdir -- "$recording"
"$recorder" app record "$recording" --name factory-intake-route-create --http --no-traps \
    --inputs "$proof/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
jq -e '.error == "intake_route_limit"' "$recording/rust/app-cases/http/capped-board.body" >/dev/null
jq -e '.error == "join_retired"' "$recording/rust/app-cases/http/join-before-board-lookup.body" >/dev/null
prepare_refusals
"$recorder" app replay "$recording" --build "$native" --json > "$recording/native.json" || {
    jq '{total,passed,fallback,failed:(.cases // [] | map(select(.pass == false)))}' "$recording/native.json" >&2
    exit 1
}
total=$(jq -s length "$proof/inputs.jsonl")
jq -e --argjson total "$total" '.total == $total and .passed == .total and .fallback.names == []' "$recording/native.json" >/dev/null
printf 'PASS intake rule creation refusals: %s HTTP cases, zero fallback\n' "$total"

serve() {
    local log=$1
    shift
    PORT=${base##*:} setsid "$@" > "$log" 2>&1 &
    server=$!
    for ((i=0; i<200; i++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        if ! kill -0 "$server" 2>/dev/null; then break; fi
        sleep .1
    done
    cat "$log" >&2
    return 1
}
post() {
    local path=$1 data=$2 file=$3
    curl -sS --max-time 20 -o "$file" -w '%{http_code}' -X POST \
        -H 'Content-Type: application/json' -H "Origin: $base" -H 'User-Agent: IntakeRuleCreateParity/1.0' \
        --data "$data" "$base$path"
}
create() {
    local path=$1 data=$2 file=$3 status
    status=$(post "$path" "$data" "$file.raw")
    if [[ $status != 201 ]]; then printf '%s: expected 201, got %s\n' "$file" "$status"; cat "$file.raw"; return 1; fi
    jq -e '.intakeRoute | (.id | test("^[0-9a-f-]{36}$")) and (.createdAt | test("\\.[0-9]{3}Z$"))
           and .createdBy == "local" and .updatedBy == "local" and .updatedAt >= .createdAt' "$file.raw" >/dev/null
    jq -S '.intakeRoute |= del(.id,.createdAt,.updatedAt)' "$file.raw" > "$file.json"
}
snapshot() {
    psql_local -c "SELECT jsonb_agg(to_jsonb(r) ORDER BY factory_project_id,position) FROM factory_intake_routes r
       WHERE org_id='local' AND factory_project_id IN ('$project','$legacy','$cold','$capped')"
}
exercise() {
    local dir=$1 warm_route cap_job_a cap_job_b
    mkdir -- "$dir"
    [[ $(post "$root/$cold/intake-routes" '{"name":"Bad cold","target":{"boardKey":"work"},"when":{"operator":"AND","conditions":[{"field":"event.type","operator":"equals","value":"pull_request.opened"}]}}' "$dir/cold-refusal.json") == 422 ]]
    [[ $(psql_local -c "SELECT count(*) FROM factory_intake_route_locks WHERE factory_project_id='$cold'") == 0 ]]
    create "$path" '{"name":"  Dense restore　","enabled":false,"target":{"boardKey":"alpha"}}' "$dir/dense"
    jq -e '.intakeRoute | .name == "Dense restore" and (.enabled|not) and .position == 1 and .revision == 2 and .on == ["work_item.created"]' "$dir/dense.raw" >/dev/null
    psql_local -c "SELECT jsonb_agg(jsonb_build_array(name,position,revision,updated_by) ORDER BY position)
      FROM factory_intake_routes WHERE org_id='local' AND factory_project_id='$project'" > "$dir/dense-positions.json"
    jq -e '. == [["Work issue fallback",0,1,"fixture"],["Dense restore",1,2,"local"],["Work PR fallback",2,2,"local"],["Issue only to Alpha",3,2,"local"],["Disabled route",4,2,"local"],["Move-only rule",5,2,"local"]]' "$dir/dense-positions.json" >/dev/null
    [[ $(psql_local -c "SELECT intake_order IS NULL FROM factory_intake_route_locks WHERE factory_project_id='$project'") == t ]]
    psql_local <<SQL
UPDATE factory_intake_routes SET position = (position + 1) * 10,
   when_condition = CASE name WHEN 'Work issue fallback' THEN '{"operator":"AND","conditions":[{"field":"source.kind","operator":"equals","value":"issue"}]}'::jsonb
    WHEN 'Work PR fallback' THEN '{"operator":"AND","conditions":[{"field":"source.kind","operator":"equals","value":"pull_request"}]}'::jsonb ELSE when_condition END
WHERE org_id='local' AND factory_project_id='$project';
UPDATE factory_intake_route_locks SET intake_order = '["alpha","work","new","zebra"]',intake_order_origin='explicit'
WHERE org_id='local' AND factory_project_id='$project';
SQL
    create "$path" '{"name":"Sparse arrival","target":{"boardKey":"zebra"},"on":["work_item.opened","pull_request.opened"]}' "$dir/sparse"
    jq -e '.intakeRoute | .position == 29 and .revision == 2 and .enabled and .problems == []' "$dir/sparse.raw" >/dev/null
    [[ $(psql_local -c "SELECT revision FROM factory_intake_routes WHERE factory_project_id='$project' AND name='Work PR fallback'") == 2 ]]
    # The existing move-only and disabled rules do not cover PR arrivals. Turn the sparse rule
    # off and make the PR catch-all moves-only; the next both-kind rule must append.
    psql_local -c "UPDATE factory_intake_routes SET enabled = name != 'Sparse arrival' AND enabled,
      opened_files_pull_requests = CASE WHEN name='Work PR fallback' THEN NULL ELSE opened_files_pull_requests END
      WHERE org_id='local' AND factory_project_id='$project'"
    create "$path" '{"name":"Incomplete catch-alls","target":{"boardKey":"zebra"},"on":["work_item.opened","pull_request.opened"]}' "$dir/append"
    jq -e '.intakeRoute | .position == 61 and .revision == 1 and .problems == []' "$dir/append.raw" >/dev/null
    warm_route='{"name":"Move linked PRs","target":{"boardKey":"work","moveToBoardKey":"new","phaseKey":"done"},"on":["pull_request.opened"],"pullRequestOpenedMovesOnly":true,"outsiderPullRequestsGated":true,"when":{"operator":"AND","conditions":[{"field":"author.trusted","operator":"equals","value":true}]}}'
    create "$path" "$warm_route" "$dir/moves"
    jq -e '.intakeRoute | .position == 62 and .revision == 1 and .pullRequestOpenedMovesOnly and .outsiderPullRequestsGated and .when.conditions[0].field == "item.trusted" and .target.phaseKey == "done" and .problems == []' "$dir/moves.raw" >/dev/null
    create "$root/$cold/intake-routes" '{"name":"First cold rule","target":{"boardKey":"work"},"on":["work_item.opened"]}' "$dir/cold"
    [[ $(psql_local -c "SELECT count(*) FROM factory_intake_routes WHERE factory_project_id='$cold'") -gt 1 ]]
    local cap_input='{"name":"Last allowed rule","target":{"boardKey":"custom"},"on":["work_item.closed"]}'
    post "$root/$capped/intake-routes" "$cap_input" "$dir/cap-a.raw" > "$dir/cap-a.status" &
    cap_job_a=$!
    post "$root/$capped/intake-routes" "$cap_input" "$dir/cap-b.raw" > "$dir/cap-b.status" &
    cap_job_b=$!
    wait "$cap_job_a" "$cap_job_b"
    [[ $(sort "$dir"/cap-?.status | paste -sd,) == 201,422 ]]
    jq -s -e '[.[] | select(.error == "intake_route_limit")] | length == 1' "$dir"/cap-?.raw >/dev/null
    [[ $(psql_local -c "SELECT count(*) FROM factory_intake_routes WHERE factory_project_id='$capped' AND board_key='custom'") == 100 ]]
    snapshot > "$dir/state.raw"
    jq -Se 'map((if (.id | startswith("e317")) then . else .id = .name | .created_at = "new" end)
        | if (.updated_at != "2026-01-01T00:00:00+00:00") then .updated_at = "changed" else . end)' "$dir/state.raw" > "$dir/state.json"
    psql_local -c "SELECT jsonb_agg(jsonb_build_array(factory_project_id,intake_order,intake_order_origin,intake_evaluator,seeded_defaults) ORDER BY factory_project_id)
      FROM factory_intake_route_locks WHERE org_id='local' AND factory_project_id IN ('$project','$legacy','$cold','$capped')" > "$dir/locks.json"
    jq -e --arg p "$project" 'map(select(.[0] == $p)) | .[0][1:4] == [["alpha","work","new","zebra"],"explicit","intake-order"]' "$dir/locks.json" >/dev/null
    psql_local -c "SELECT jsonb_agg(to_jsonb(a) - 'id' - 'occurred_at' ORDER BY occurred_at,a.id) FROM audit_events a
      WHERE a.action='factory.intake_route.created' AND a.org_id='local' AND a.factory_project_id IN ('$project','$cold','$capped')" > "$dir/audit.raw"
    jq -e --slurpfile state "$dir/state.raw" 'length == 6 and all(.[];
      .actor_type == "human" and .actor_id == "local" and .context.userAgent == "IntakeRuleCreateParity/1.0"
      and (.targets[0] as $target | .factory_project_id as $p | $target.type == "intake_route"
        and any($state[0][]; .id == $target.id and .name == $target.name and .factory_project_id == $p)))' "$dir/audit.raw" >/dev/null
    jq -S 'map(.targets[0].id = .targets[0].name) | sort_by(.targets[0].name)' "$dir/audit.raw" > "$dir/audit.json"
}
prepare
serve "$proof/original.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
exercise "$proof/original"
stop_server
prepare
serve "$proof/native.log" "$native"
exercise "$proof/native"
stop_server
for case in cold-refusal dense dense-positions sparse append moves cold state locks audit; do
    diff -u -- "$proof/original/$case.json" "$proof/native/$case.json"
done
printf 'PASS PostgreSQL cold bootstrap, dense and sparse inserts, incomplete catch-alls, move-only flags, concurrent cap, saved order, and creation audit\n'
