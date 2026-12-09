#!/usr/bin/env bash
# Compare Factory's single-rule reads and edits against the patched original.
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
proof=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-route-edit-replay.XXXXXX")
printf 'Intake rule edit replay: %s\n' "$proof"
export TZ=UTC
unset SCARLETT_PARITY_NATIVE_ONLY FACTORY_INTAKE_EVALUATOR
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
prefix=e3100000-0000-4000-8000-00000000000
project=${prefix}1 legacy=${prefix}2 cold=${prefix}3 foreign=${prefix}8
routes=e3140000-0000-4000-8000-00000000000
rule=${routes}1 move_only=${routes}5 orphan=e3150000-0000-4000-8000-000000000003 join=e3150000-0000-4000-8000-000000000005
missing=eeee0000-0000-4000-8000-000000000005
path=/web/factory/projects/$project/intake-routes
old_path=/web/factory/projects/$legacy/intake-routes
base=http://127.0.0.1:4128

psql_local() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
reset() {
    psql_local -c "DELETE FROM audit_events WHERE factory_project_id IN ('$project','$legacy') AND action = 'factory.intake_route.updated'"
    psql_local -f "$source_dir/factory-intake-order-fixtures.sql"
}
prepare() {
    reset
    psql_local <<SQL
UPDATE factory_intake_routes SET
    id = ((CASE factory_project_id WHEN '$project' THEN 'e314' ELSE 'e315' END) || '0000-0000-4000-8000-00000000000' || (position + 1))::uuid,
    updated_by = 'fixture',
    outsider_pull_requests_gated = CASE WHEN position = 0 THEN NULL ELSE outsider_pull_requests_gated END
WHERE factory_project_id IN ('$project','$legacy') AND org_id = 'local';
UPDATE factory_intake_route_locks SET intake_order = '["alpha","work","new","zebra"]', intake_order_origin = NULL
WHERE factory_project_id = '$project' AND org_id = 'local';
UPDATE factory_intake_route_locks SET intake_order = '["work","review"]', intake_order_origin = 'explicit'
WHERE factory_project_id = '$legacy' AND org_id = 'local';
INSERT INTO factory_intake_routes (id, org_id, factory_project_id, name, enabled, position, board_key, revision, created_by, updated_by, created_at, updated_at)
SELECT ('e3160000-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid, 'local', '$legacy', 'Rule ' || n, false, n+4, 'review', 1,
       'fixture', 'fixture', '2026-01-01', '2026-01-01'
FROM generate_series(1,99) n;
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

jq -cn --arg path "$path" --arg old "$old_path" --arg rule "$rule" --arg move "$move_only" \
    --arg join "$join" --arg orphan "$orphan" --arg missing "$missing" --arg cold "$cold" --arg foreign "$foreign" '
    def get($name; $path): {name:$name, method:"GET", path:$path};
    def patch($name; $path; $body): {name:$name, method:"PATCH", path:$path, body:$body};
    def edit($name; $path; $value): patch($name; $path; ($value|tojson));
    def change($name; $value): edit($name; ($path+"/"+$rule); ({expectedRevision:1}+$value));
    def group($members): {operator:"AND",conditions:$members};
    def leaf($field; $op; $value): {field:$field,operator:$op,value:$value};
    get("stored-rule"; $path+"/"+$rule),
    get("read-uppercase-route-id"; $path+"/"+($rule|ascii_upcase)),
    get("move-only-rule"; $path+"/"+$move),
    get("rule-with-missing-board"; $old+"/"+$orphan),
    get("retired-join-rule"; $old+"/"+$join),
    get("missing-rule-on-cold-project"; "/web/factory/projects/"+$cold+"/intake-routes/"+$missing),
    get("other-org"; "/web/factory/projects/"+$foreign+"/intake-routes/"+$rule),
    patch("invalid-project-before-body"; "/web/factory/projects/missing/intake-routes/bad"; "{bad"),
    patch("invalid-route-before-body"; $path+"/bad"; "{bad"),
    patch("invalid-json"; $path+"/"+$rule; "{bad"),
    edit("non-object"; $path+"/"+$rule; []),
    edit("missing-revision-and-unknown"; $path+"/"+$rule; {name:"New name",unrecognized:0}),
    change("empty-patch"; {}),
    change("empty-patch-and-unknown"; {unknown:true}),
    change("strips-whitespace-before-minimum"; {name:" \t \n"}),
    change("unicode-name-121"; {name:("😀"*121)}),
    change("reject-nullable-required-fields"; {name:null,enabled:null,target:null,on:null,outsiderPullRequestsGated:null}),
    change("target-order-and-unknowns"; {target:{boardKey:"_invalid",phaseKey:[],joinClosedIssue:"yes",moveToBoardKey:("!"*129),unknown:1}}),
    change("target-needs-board-key"; {target:{phaseKey:null}}),
    change("name-with-bad-revision"; {name:"",expectedRevision:-9007199254740992}),
    change("revision-too-large"; {enabled:true,expectedRevision:9007199254740992}),
    change("revision-fraction"; {enabled:true,expectedRevision:1.5}),
    change("zero-revision"; {enabled:true,expectedRevision:0}),
    change("empty-events"; {on:[]}),
    change("duplicate-events"; {on:["work_item.opened","work_item.opened"]}),
    change("unknown-and-activity-events"; {on:[{},["bad",null],"work_item.commented","work_item.edited","no.such.event"]}),
    change("old-gate-can-only-be-disabled"; {outsiderPullRequestsGated:true}),
    change("root-rule-shape"; {when:{operator:"and",conditions:[],unexpected:1}}),
    change("empty-nested-group"; {when:group([group([])])}),
    change("oversized-nested-group"; {when:group([group([range(21)|false])])}),
    change("oversized-root-group"; {when:group([range(21)|false])}),
    change("rule-depth-four"; {when:group([group([group([group([])])])])}),
    change("invalid-field-and-operator"; {when:group([leaf("some.field";"bad";true)])}),
    change("condition-refinement-order"; {when:group([{field:"item.labels",operator:"in"},leaf("item.title";"exists";true),leaf("source.kind";"greater_than";[]),leaf("item.title";"in";"word")] )}),
    change("too-long-condition-string"; {when:group([leaf("item.title";"contains";("ā"*501))])}),
    change("too-long-condition-list"; {when:group([leaf("item.title";"in";[range(101)|"title"])])}),
    change("too-long-condition-list-member"; {when:group([leaf("item.title";"in";[("ā"*501)])])}),
    change("null-not-condition-value"; {when:group([leaf("item.title";"equals";null)])}),
    change("stored-events-refuse-event-filters"; {when:group([group([leaf("event.reason";"equals";"canceled")])])}),
    change("stored-events-refuse-card-phase"; {when:group([leaf("card.phase";"equals";"landing")])}),
    change("reason-needs-close-event"; {on:["pull_request.opened"],when:group([leaf("event.reason";"equals";"canceled")])}),
    change("changes-need-update-event"; {on:["work_item.closed"],when:group([leaf("event.assignees.added";"contains";"octocat")])}),
    change("join-retired-before-fixed-board"; {target:{boardKey:"nope",joinClosedIssue:true}}),
    change("origin-board-fixed-before-registry"; {target:{boardKey:"nope"}}),
    change("unknown-phase-before-revision"; {expectedRevision:2,target:{boardKey:"work",phaseKey:"nope"}}),
    change("terminal-phase-cannot-take-arrival"; {target:{boardKey:"work",phaseKey:"done"}}),
    change("move-on-arrival-refused"; {target:{boardKey:"work",moveToBoardKey:"new"}}),
    change("unknown-move-board"; {on:["work_item.closed"],target:{boardKey:"work",moveToBoardKey:"nope"}}),
    edit("event-not-allowed-on-join"; $old+"/"+$join; {expectedRevision:1,on:["work_item.closed"]}),
    edit("terminal-phase-cannot-take-joined-card"; $old+"/"+$join; {expectedRevision:1,target:{boardKey:"work",phaseKey:"done",joinClosedIssue:true}}),
    edit("capped-destination"; $old+"/"+$orphan; {expectedRevision:1,target:{boardKey:"review"}}),
    edit("missing-with-target"; $path+"/"+$missing; {expectedRevision:1,target:{boardKey:"work"}}),
    edit("missing-without-target"; $path+"/"+$missing; {expectedRevision:1,name:"Gone"}),
    edit("uppercase-edit-does-not-match-stored-id"; $path+"/"+($rule|ascii_upcase); {expectedRevision:1,on:["work_item.opened"]}),
    change("revision-check-before-merged-validation"; {expectedRevision:7,when:group([leaf("card.phase";"equals";"landing")])})
' > "$proof/inputs.jsonl"

record_replay() {
    local label=$1 inputs=$2 recording=$proof/$1 cases
    mkdir -- "$recording"
    prepare
    "$recorder" app record "$recording" --name "factory-intake-route-edit-$label" --http --no-traps \
        --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
    cases=$recording/rust/app-cases/http
    if [[ $label == local ]]; then
        jq -e '.error == "intake_route_limit"' "$cases/capped-destination.body" >/dev/null
    else
        jq -e '.error == "intake_route_board_fixed"' "$cases/forced-before-registry.body" >/dev/null
    fi
    prepare
    "$recorder" app replay "$recording" --build "$native" --json > "$recording/native.json" || {
        jq '{total,passed,fallback,failed:(.cases // [] | map(select(.pass == false)))}' "$recording/native.json" >&2
        return 1
    }
    local total
    total=$(jq -s length "$inputs")
    jq -e --argjson total "$total" '.total == $total and .passed == .total and .fallback.names == []' "$recording/native.json" >/dev/null
    printf 'PASS intake rule edit %s: %s HTTP cases, zero fallback\n' "$label" "$total"
}
record_replay local "$proof/inputs.jsonl"
jq -cn --arg rule "$orphan" --arg path "$old_path" '{name:"forced-before-registry",method:"PATCH",path:($path+"/"+$rule),body:({expectedRevision:1,target:{boardKey:"work",phaseKey:"not-a-phase"}}|tojson)}' > "$proof/forced.jsonl"
FACTORY_INTAKE_EVALUATOR=intake-order record_replay forced "$proof/forced.jsonl"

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
patch() {
    local expected=$1 path=$2 data=$3 file=$4 code
    code=$(curl -sS --max-time 15 -o "$file" -w '%{http_code}' -X PATCH \
        -H 'Content-Type: application/json' -H "Origin: $base" -H 'User-Agent: IntakeRuleEditParity/1.0' \
        --data "$data" "$base$path")
    if [[ $code != "$expected" ]]; then printf '%s: expected %s, got %s\n' "$file" "$expected" "$code"; cat "$file"; return 1; fi
}
snapshot() {
    psql_local -c "SELECT jsonb_agg(to_jsonb(r) ORDER BY factory_project_id, position) FROM factory_intake_routes r
        WHERE org_id = 'local' AND factory_project_id IN ('$project','$legacy')"
}
exercise() {
    local dir=$1
    mkdir -- "$dir"
    curl -sS "$base/web/factory/projects/$cold/intake-routes/$missing" > "$dir/cold.json"
    jq -e '. == {error:"intake_route_not_found"}' "$dir/cold.json" >/dev/null
    [[ $(psql_local -c "SELECT count(*) FROM factory_intake_route_locks WHERE factory_project_id = '$cold'") == 0 ]]
    snapshot > "$dir/before.raw"
    patch 409 "$path/$rule" '{"expectedRevision":2,"enabled":false}' "$dir/stale.json"
    snapshot > "$dir/stale.raw"
    diff -u -- "$dir/before.raw" "$dir/stale.raw"
    patch 200 "$path/$rule" '{"expectedRevision":1,"name":" Updated intake ","enabled":false,"target":{"boardKey":"work","moveToBoardKey":"new","phaseKey":"done"},"when":{"operator":"AND","conditions":[{"operator":"OR","conditions":[{"field":"author.trusted","operator":"equals","value":true},{"field":"event.reason","operator":"equals","value":"canceled"}]}]},"on":["work_item.closed"],"outsiderPullRequestsGated":false}' "$dir/updated.raw"
    snapshot > "$dir/updated-db.raw"
    patch 422 "$path/$rule" '{"expectedRevision":2,"on":["pull_request.merged"]}' "$dir/merged-refusal.json"
    jq -e '.error == "invalid_intake_route" and (.message | startswith("`event.reason`"))' "$dir/merged-refusal.json" >/dev/null
    patch 200 "$old_path/$orphan" '{"expectedRevision":1,"target":{"boardKey":"work"}}' "$dir/retargeted.raw"
    patch 200 "$path/$rule" '{"expectedRevision":2,"name":"Updated intake"}' "$dir/repeated.raw"
    snapshot > "$dir/final.raw"
    psql_local -c "SELECT jsonb_agg(jsonb_build_array(factory_project_id,intake_order,intake_order_origin,intake_evaluator) ORDER BY factory_project_id)
        FROM factory_intake_route_locks WHERE org_id='local' AND factory_project_id IN ('$project','$legacy')" > "$dir/locks.json"
    psql_local -c "SELECT jsonb_agg(to_jsonb(a) - 'id' - 'occurred_at' ORDER BY occurred_at,id) FROM audit_events a
        WHERE action='factory.intake_route.updated' AND org_id='local' AND factory_project_id IN ('$project','$legacy')" > "$dir/audit.json"
    patch 200 "$path/$rule" '{"expectedRevision":3,"when":null,"on":["work_item.opened"],"target":{"boardKey":"work"}}' "$dir/cleared.raw"
    jq -e '.intakeRoute | .when == null and .target.moveToBoardKey == null and .on == ["work_item.opened"] and .revision == 4' "$dir/cleared.raw" >/dev/null
    local move_input
    move_input=$(jq -cn '{expectedRevision:1,name:(" 　"+("😀"*120)+"　 "),target:{boardKey:"new",moveToBoardKey:"work",phaseKey:"done"}}')
    patch 200 "$path/$move_only" "$move_input" "$dir/move-only.raw"
    jq -e '.intakeRoute | .name == ("😀"*120) and .pullRequestOpenedMovesOnly and .target.phaseKey == "done" and .problems == []' "$dir/move-only.raw" >/dev/null
    for case in updated retargeted repeated cleared move-only; do jq -S '.intakeRoute.updatedAt = "changed"' "$dir/$case.raw" > "$dir/$case.json"; done
    for case in updated-db final; do jq -S 'map(if .revision > 1 then .updated_at = "changed" else . end)' "$dir/$case.raw" > "$dir/$case.json"; done
}
prepare
serve "$proof/original.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
curl -fsS --max-time 15 "$base$path/reroute" | jq -S . > "$proof/original-reroute.json"
exercise "$proof/original"
stop_server
prepare
serve "$proof/preview.log" "$native"
curl -fsS --max-time 15 "$base$path/reroute" | jq -S . > "$proof/native-reroute.json"
stop_server
diff -u -- "$proof/original-reroute.json" "$proof/native-reroute.json"
printf 'PASS reroute preview matched in native-only mode\n'
prepare
serve "$proof/native.log" "$native"
exercise "$proof/native"
stop_server
for case in cold stale updated retargeted repeated updated-db final locks audit merged-refusal cleared move-only; do
    diff -u -- "$proof/original/$case.json" "$proof/native/$case.json"
done
jq -e --arg rule "$rule" --arg orphan "$orphan" '
    map(select(.revision > 1)) | length == 2 and
    any(.[]; .id == $rule and .revision == 3 and .position == 0 and .created_by == "local" and .updated_by == "local"
        and .updated_at != .created_at and .name == "Updated intake" and (.enabled|not) and (.outsider_pull_requests_gated|not)
        and .when_condition.conditions[0].conditions[0].field == "item.trusted" and .on_events == ["work_item.closed"]
        and .move_to_board_key == "new" and .phase_key == "done" and .opened_files_pull_requests == true)
    and any(.[]; .id == $orphan and .revision == 2 and .position == 2 and .board_key == "work" and .on_events == null)
' "$proof/native/final.raw" >/dev/null
jq -e 'map(.[1:]) == [[null,null,"intake-order"],[["work","review"],"explicit","route-list"]]' "$proof/native/locks.json" >/dev/null
jq -e --arg rule "$rule" --arg orphan "$orphan" '
    all(.[]; .actor_id == "local" and .actor_type == "human" and .context.userAgent == "IntakeRuleEditParity/1.0")
    and map(.targets[0] | [.type,.id,.name]) == [["intake_route",$rule,"Updated intake"],["intake_route",$orphan,"Orphan route"],["intake_route",$rule,"Updated intake"]]
' "$proof/native/audit.json" >/dev/null
printf 'PASS PostgreSQL revision, stored predicates, extended targets, flags, cached order, and audit effects\n'
