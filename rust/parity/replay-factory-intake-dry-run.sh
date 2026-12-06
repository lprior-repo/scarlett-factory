#!/usr/bin/env bash
# Compare Factory intake checks against the patched original.
set -euo pipefail
surface=${4:-dry-run}
if (( $# < 3 || $# > 4 )) || [[ $surface != dry-run && $surface != test ]]; then
    printf 'Usage: %s LAB RUST_ANYTHING CANDIDATE [dry-run|test]\n' "$0" >&2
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
proof=$(mktemp -d "$lab/factory-intake-$surface-replay.XXXXXX")
printf 'Intake %s replay: %s\n' "$surface" "$proof"
export TZ=UTC
unset FACTORY_INTAKE_EVALUATOR SCARLETT_PARITY_NATIVE_ONLY
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

sql() { psql "$DATABASE_URL" -XAtq -F $'\t' -v ON_ERROR_STOP=1 "$@"; }
source "$source_dir/factory-intake-dry-run-fixtures.bash"
if [[ $surface == test ]]; then
    source "$source_dir/factory-intake-test-fixtures.bash"
fi
reset() {
    if [[ $surface == test ]]; then
        sql -c "DELETE FROM factory_deferred_decisions WHERE id::text LIKE 'e3190001-%';
                DELETE FROM factory_rule_evaluations WHERE id = 'e3190002-0000-4000-8000-000000000002';
                DELETE FROM factory_rule_ingress WHERE id::text LIKE 'e3190002-%';"
    fi
    sql -c "DELETE FROM factory_intake_decisions WHERE id::text LIKE 'e317000%';"
    sql -f "$source_dir/factory-intake-order-fixtures.sql"
}
prepare() {
    reset
    sql -f "$source_dir/factory-intake-reroute-fixtures.sql"
    load_dry_run_fixtures
    if [[ $surface == test ]]; then
        load_test_fixtures
    fi
}
trap reset EXIT

if [[ $surface == dry-run ]]; then
jq -cn '
    def request($name;$id;$body): {name:$name,method:"POST",path:("/web/factory/projects/"+$id+"/intake/dry-run"),body:$body};
    def project($n): "e3100000-0000-4000-8000-00000000000"+($n|tostring);
    def run($name;$n;$body): request($name;project($n);($body|tojson));
    def check($name;$body): run($name;1;$body);
    def rule($name): {name:$name,target:{}};
    def board($key;$routes): {boardKey:$key,routes:$routes};
    def draft($key;$routes): {boards:[board($key;$routes)]};
    def leaf($field;$operator;$value): {field:$field,operator:$operator,value:$value};
    def group($conditions): {operator:"AND",conditions:$conditions};
    def matches($name;$conditions): rule($name)+{when:group($conditions)};
    check("saved";{}),
    run("legacy";2;{}),
    run("unresolved-limit-before-filter";7;{}),
    check("explicit-empty-draft";{boards:[]}),
    check("reversed-order";{order:["zebra","work","new","alpha"]}),
    check("empty-board-replacement";draft("alpha";[])),
    check("only-route-id-changes";draft("alpha";[matches("New rule";[leaf("item.title";"contains";"Match")])+{on:["work_item.opened"]}])),
    check("same-board-and-other-board-loss";draft("alpha";[rule("Winner"),rule("Intra-board loss"),rule("Disabled")+{enabled:false}])),
    check("includes-count-for-drafted-id";draft("alpha";[rule("Renamed")+{id:"e3170000-0000-4000-8000-100000000002"}])),
    check("closed-scoped-facts";draft("alpha";[
        matches("Open linked issue";[leaf("pullRequest.closesIssue";"equals";true),leaf("closedIssue.phase";"equals";"landing"),leaf("closedIssue.hasPullRequest";"equals";true)]),
        matches("Jira facts";[leaf("source.repository";"equals";"OPS"),leaf("item.author";"equals";"casey"),leaf("item.key";"equals";"TEAM-7")])])),
    check("linear-author";draft("alpha";[matches("Linear author";[leaf("item.author";"equals";"alex")])])),
    check("linear-state";draft("alpha";[matches("Linear state";[leaf("item.state";"equals";"Todo")])])),
    check("linear-key";draft("alpha";[matches("Linear key";[leaf("item.key";"equals";"ENG-42")])])),
    check("linear-repository";draft("alpha";[matches("Linear repository";[leaf("source.repository";"equals";"ENG")])])),
    check("linear-assignee";draft("alpha";[matches("Linear assignee";[leaf("item.assignees";"contains";"Sam")])])),
    check("linear-invalid-filter";draft("alpha";[matches("Invalid Linear filter";[leaf("item.assignees";"unknown";"Sam")])])),
    run("refused-phase-is-not-a-match";2;{order:["review","work"],boards:[board("review";[rule("Resting")+{target:{phaseKey:"intake"}}])]}),
    request("invalid-project-before-body";"bad";"{bad"),
    request("foreign-project-before-body";project(8);"{bad"),
    request("invalid-json-before-bootstrap";project(3);"{bad"),
    check("body-array";[]),
    check("root-is-strict";{unexpected:1}),
    check("bad-board-and-order-types";{boards:null,order:8}),
    check("duplicate-board";{boards:[board("alpha";[]),board("alpha";[])]}),
    check("duplicate-board-and-length";{boards:[board("";[]),board("";[])]}),
    check("duplicate-order-slots";{order:["work","work"]}),
    check("short-order";{order:[]}),
    check("order-set-mismatch";{order:["work","new","zebra","invented"]}),
    check("unknown-draft-board";draft("invented";[])),
    check("bad-nested-board";{boards:[0,{boardKey:0,routes:[],test:8}]}),
    check("bad-nested-rule";draft("alpha";[{id:"bad",name:"  ",enabled:1,when:{operator:"OR",conditions:[]},target:{phaseKey:false,moveToBoardKey:[],joinClosedIssue:0,unexpected:true},on:[],test:8}])),
    check("too-many-rules";draft("alpha";[range(101)|rule("Over limit")])),
    check("reused-rule-on-another-board";draft("alpha";[rule("ID collision")+{id:"e3170000-0000-4000-8000-100000000000"}])),
    check("unknown-phase";draft("alpha";[rule("Missing phase")+{target:{phaseKey:"not-a-phase"}}])),
    check("non-arrival-events-may-target-terminal";draft("alpha";[rule("Move only")+{target:{phaseKey:"done"},on:["work_item.closed"]}])),
    check("terminal-arrival";draft("alpha";[rule("Finished")+{target:{phaseKey:"done"}}])),
    check("no-cross-board-arrivals";draft("alpha";[rule("Invalid arrival")+{target:{moveToBoardKey:"new"}}])),
    check("unknown-move-destination";draft("alpha";[rule("Invalid move")+{target:{moveToBoardKey:"absent"},on:["work_item.closed"]}])),
    check("join-rule-does-not-place";draft("alpha";[rule("Join PR")+{target:{joinClosedIssue:true},on:["pull_request.opened"]}]))
' > "$proof/inputs.jsonl"
jq -c 'select(.name == "saved" or .name == "reversed-order")' "$proof/inputs.jsonl" > "$proof/forced.jsonl"
jq -cn '{
    name:"cold-draft",method:"POST",
    path:"/web/factory/projects/e3100000-0000-4000-8000-000000000003/intake/dry-run",
    body:({boards:[{boardKey:"work",routes:[]}]} | tojson)
}' > "$proof/cold.jsonl"
fi

state() {
    sql -v allow_bootstrap="${1:-false}" <<'SQL'
SELECT 'board_item', to_jsonb(b) FROM factory_board_items b WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'work_item', to_jsonb(w) FROM factory_work_items w WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'source', to_jsonb(s) FROM factory_work_item_sources s WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'decision', to_jsonb(d) FROM factory_intake_decisions d WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'deferred', to_jsonb(d) FROM factory_deferred_decisions d WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'ingress', to_jsonb(i) FROM factory_rule_ingress i WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'route', to_jsonb(r) FROM factory_intake_routes r WHERE factory_project_id LIKE 'e3100000-%'
    AND (NOT :'allow_bootstrap'::boolean OR factory_project_id <> 'e3100000-0000-4000-8000-000000000003') ORDER BY id;
SELECT 'order', to_jsonb(l) - 'locked_at' FROM factory_intake_route_locks l WHERE factory_project_id LIKE 'e3100000-%'
    AND (NOT :'allow_bootstrap'::boolean OR factory_project_id <> 'e3100000-0000-4000-8000-000000000003') ORDER BY id;
SELECT 'audit', to_jsonb(a) FROM audit_events a WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SQL
}

cold_bootstrap_state() {
    sql <<'SQL'
SELECT 'route', to_jsonb(r) - 'id' - 'created_at' - 'updated_at' FROM factory_intake_routes r
    WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000003' ORDER BY position;
SELECT 'order', to_jsonb(l) - 'id' - 'locked_at' FROM factory_intake_route_locks l
    WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000003' ORDER BY org_id;
SQL
}

run_replay() {
    local label=$1 evaluator=$2 inputs=$3 allow_bootstrap=${4:-false} count recording
    recording=$proof/$label
    count=$(wc -l < "$inputs")
    mkdir -- "$recording"
    prepare
    state "$allow_bootstrap" > "$recording/original-before.tsv"
    if [[ $allow_bootstrap == true ]]; then
        cold_bootstrap_state > "$recording/original-bootstrap-before.tsv"
        [[ ! -s $recording/original-bootstrap-before.tsv ]]
    fi
    FACTORY_INTAKE_EVALUATOR=$evaluator "$recorder" app record "$recording" --name "factory-intake-$surface" \
        --http --no-traps --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- npm --prefix "$lab" run dev
    state "$allow_bootstrap" > "$recording/original-after.tsv"
    diff -u -- "$recording/original-before.tsv" "$recording/original-after.tsv" > "$recording/original-state.diff"
    if [[ $allow_bootstrap == true ]]; then
        cold_bootstrap_state > "$recording/original-bootstrap.tsv"
        [[ $(sql -c "SELECT intake_order::text FROM factory_intake_route_locks
            WHERE org_id='local' AND factory_project_id='e3100000-0000-4000-8000-000000000003'") == '["work"]' ]]
        grep -q '^route' "$recording/original-bootstrap.tsv"
    fi
    prepare
    state "$allow_bootstrap" > "$recording/native-before.tsv"
    if [[ $allow_bootstrap == true ]]; then
        cold_bootstrap_state > "$recording/native-bootstrap-before.tsv"
        [[ ! -s $recording/native-bootstrap-before.tsv ]]
    fi
    FACTORY_INTAKE_EVALUATOR=$evaluator "$recorder" app replay "$recording" --build "$native" --json > "$recording/native.json" || {
        cat -- "$recording/native.json"
        return 1
    }
    jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$recording/native.json" >/dev/null
    state "$allow_bootstrap" > "$recording/native-after.tsv"
    diff -u -- "$recording/native-before.tsv" "$recording/native-after.tsv" > "$recording/native-state.diff"
    if [[ $allow_bootstrap == true ]]; then
        cold_bootstrap_state > "$recording/native-bootstrap.tsv"
        diff -u -- "$recording/original-bootstrap.tsv" "$recording/native-bootstrap.tsv"
        printf 'PASS %s: matching bootstrap, with no draft, card, decision, or audit writes\n' "$label"
    else
        printf 'PASS %s: %s native intake %s cases, no fallback or stored-state changes\n' "$label" "$count" "$surface"
    fi
}
if [[ $surface == test ]]; then
    run_test_cases
    exit
fi
run_replay saved '' "$proof/inputs.jsonl"
run_replay forced-route-list route-list "$proof/forced.jsonl"
run_replay cold '' "$proof/cold.jsonl" true

cases=$proof/saved/rust/app-cases/http
jq -e '.sampled == 200 and (has("changed")|not) and .evaluator == "intake-order"
    and any(.items[]; .kind == "card")' "$cases/saved.body" >/dev/null
jq -e '(.items | map(.key) | unique | length) == 200
    and ([.items[] | select(.key == "e3110000-0000-4000-8000-000000000203") | .kind] == ["card"])
    and ([.items[] | select(.key == "e3110000-0000-4000-8000-000000000202") | .kind] == ["not_routed"])
    and all(.items[]; .key != "foreign-arrival" and .key != "resolved-arrival" and .key != "missing-arrival")
    and ([.boards[] | select(.boardKey == "alpha") | .rules[].filed] == [2])' "$cases/saved.body" >/dev/null
jq -e '.sampled == 199 and .items[0].key == "window-200" and .items[-1].key == "window-2"' "$cases/unresolved-limit-before-filter.body" >/dev/null
jq -e '.changed == 0 and any(.items[]; .placement != null and .before.routeId != .placement.routeId)' "$cases/only-route-id-changes.body" >/dev/null
jq -e '.changed == 0 and all(.items[]; .before == .placement)' "$cases/explicit-empty-draft.body" >/dev/null
jq -e '.changed > 0 and any(.items[]; .placement.boardKey != .before.boardKey)' "$cases/reversed-order.body" >/dev/null
jq -e '.boards[0].rules[1].lost[0].boardKey == "alpha" and .boards[0].lostTo == []
    and any(.boards[1:][]; any(.lostTo[]; .boardKey == "alpha" and (.keys|length) > 0))' "$cases/same-board-and-other-board-loss.body" >/dev/null
jq -e '([.items[] | select(.placement.boardKey == "alpha") | .key] | sort)
    == ["closed-open","closed-with-many-stages","closed-with-pr","jira-arrival"]' "$cases/closed-scoped-facts.body" >/dev/null
jq -e '.evaluator == "route-list" and any(.items[]; .placement.boardKey == "work")' "$proof/forced-route-list/rust/app-cases/http/reversed-order.body" >/dev/null
for case in linear-author linear-state linear-key linear-repository linear-assignee; do
    jq -e 'any(.items[]; .key | startswith("linear-")) and
        any(.items[]; .key == ("linear-" + $case) and .placement.boardKey == "alpha")' \
        --arg case "$case" "$cases/$case.body" >/dev/null
done
jq -e '.error == "invalid_intake_route"' "$cases/linear-invalid-filter.body" >/dev/null
printf 'PASS candidate cap, tie breaking, filed and closed-issue facts, and draft trace invariants\n'
