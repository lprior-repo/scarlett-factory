#!/usr/bin/env bash
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/wait-ready.sh"
if (($# != 3)); then printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "$0" >&2; exit 2; fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Refusing a database not explicitly marked disposable.\n' >&2; exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Refusing non-loopback network.\n' >&2; exit 2; }
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { printf 'Refusing lab runtime env file.\n' >&2; exit 2; }
done
cd "$lab"
root=$(mktemp -d "${TMPDIR:-/tmp}/work-item-create-replay.XXXXXX")
printf 'Work-item creation replay: %s\n' "$root"
mkdir "$root/home" "$root/recording"
export HOME="$root/home" TZ=UTC MASTRA_TELEMETRY_DISABLED=1
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=work-item-creation-parity-only
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
base=http://127.0.0.1:43893
projects=/web/factory/projects
pid=
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() {
    if [[ -n $pid ]]; then kill -TERM -- "-$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; pid=; fi
}
trap stop EXIT
native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=work-item-creation-parity-only\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

fixture=a1000000-0000-4000-8000-000000000004
jq -cn --arg path "$projects/$fixture/work-items" --arg projects "$projects" '
  def post($name;$path;$body): {name:$name,method:"POST",path:$path,body:$body,headers:{"Content-Type":"application/json"}};
  post("malformed-project-precedes-json";($projects+"/not-a-uuid/work-items");"{"),
  post("nested-tenant-precedes-json";($projects+"/a1000000-0000-4000-8000-ffffffffffff/work-items");"{"),
  post("malformed-json";$path;"{"),
  post("missing-title";$path;({board:"work"}|tojson)),
  post("invalid-external-source";$path;({title:"New",board:"work",externalSource:{type:"issue"}}|tojson)),
  post("title-over-500-astral";$path;({title:("😀"*501),board:"work"}|tojson)),
  post("unknown-board";$path;({title:"New",board:"unknown"}|tojson)),
  post("noninitial-stage";$path;({title:"New",board:"work",stages:["execute"]}|tojson))
' > "$root/refusals.jsonl"
PORT=${base##*:} "$recorder" app record "$root/recording" --name work-item-create-refusals --http --no-traps \
    --inputs "$root/refusals.jsonl" --ready 'GET /health' --ready-timeout 120 -- env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/refusal-replay.json" || {
    jq '{total,passed,fallback,groups}' "$root/refusal-replay.json"; exit 1;
}
jq -e '.total == 8 and .passed == .total and .fallback.names == []' "$root/refusal-replay.json"

start() {
    local mode=$1; shift
    setsid env HOST=127.0.0.1 PORT="${base##*:}" RUST_ANYTHING_FALLBACK_JOURNAL="$root/$mode.journal" \
        "$@" > "$root/$mode.log" 2>&1 &
    pid=$!
    wait_ready "$base/health" "$pid" || { cat "$root/$mode.log" >&2; return 1; }
}
post() {
    local mode=$1 label=$2 path=$3 status=$4 body=$5 observed
    observed=$(curl -sS --max-time 8 -H 'Content-Type: application/json' -H "User-Agent: scarlett-create/$label" \
        -H 'X-Forwarded-For: 192.0.2.90, 192.0.2.91' --data-binary "$body" \
        -o "$root/$mode.$label.json" -w '%{http_code}' "$base$path")
    if [[ $observed != "$status" ]]; then
        printf '%s %s: expected HTTP %s, received %s\n' "$mode" "$label" "$status" "$observed" >&2
        cat "$root/$mode.$label.json" >&2; return 1
    fi
}
version() {
    sql -c "SELECT version FROM factory_board_versions WHERE org_id='local' AND factory_project_id='$1'"
}
snapshot() {
    local project=$1
    sql <<SQL
WITH cards AS (
    SELECT b.id::text AS card_id, b.work_item_id, (b.metadata::jsonb->>'cardNumber')::int AS number,
        to_jsonb(b) - ARRAY['created_at','updated_at','changed_at','stage_history'] AS card,
        to_jsonb(w) - ARRAY['created_at','updated_at'] AS work,
        b.created_at = w.created_at AND b.created_at = b.updated_at AND w.created_at = w.updated_at
          AND b.changed_at >= b.created_at AND (b.stage_history::jsonb->0->>'enteredAt')::timestamptz = b.created_at AS same_filing
    FROM factory_board_items b JOIN factory_work_items w ON w.id::text=b.work_item_id
    WHERE b.org_id='local' AND b.factory_project_id='$project'
), ledger AS (
    SELECT c.number, c.card_id, i.identity, i.result::jsonb - 'transitionId' AS result,
        e.id IS NOT NULL AND e.created_at=i.created_at AS evaluated,
        (SELECT count(*) FROM factory_deferred_decisions d WHERE d.evaluation_id=e.id::text) AS deferred
    FROM cards c LEFT JOIN factory_rule_ingress i ON i.org_id='local' AND i.factory_project_id='$project'
         AND i.identity='work-item:' || c.card_id || ':initial-entry'
    LEFT JOIN factory_rule_evaluations e ON e.ingress_id=i.id::text
)
SELECT jsonb_build_object(
    'cards',(SELECT jsonb_agg(to_jsonb(c) ORDER BY number) FROM cards c),
    'ledger',(SELECT jsonb_agg(to_jsonb(l) ORDER BY number) FROM ledger l),
    'sourceCount',(SELECT count(*) FROM factory_work_item_sources s WHERE s.org_id='local' AND s.factory_project_id='$project'),
    'audit',(SELECT jsonb_agg(to_jsonb(a) - ARRAY['id','occurred_at'] ORDER BY a.context::jsonb->>'userAgent') FROM audit_events a
        WHERE a.org_id='local' AND a.factory_project_id='$project' AND a.action LIKE 'factory.work_item.%')
);
SQL
}
inspect() {
    local mode=$1 project url first second first_work second_work before again ids part
    post "$mode" project "$projects" 201 '{"name":"Explicit Work creation parity"}'
    project=$(jq -er '.project.id' "$root/$mode.project.json")
    url="$projects/$project/work-items"
    before=$(version "$project")
    post "$mode" first "$url" 200 '{"title":"  File first  ","description":"  exact words\n ","externalSource":null,"metadata":{"cardNumber":500,"tag":"hello","factoryRuleMaterializationKey":"withheld"},"sessions":{"work":{"sessionId":"synthetic-session","branch":"fixture/first","threadId":"fixture-thread","startedBy":"not the actor"}},"ignored":"field"}'
    first=$(jq -er '.workItem.id' "$root/$mode.first.json")
    first_work=$(jq -er '.workItem.workItemId' "$root/$mode.first.json")
    [[ $first != "$first_work" ]]
    again=$(version "$project"); [[ -n $again && $again != "$before" ]]
    post "$mode" second "$url" 200 "$(jq -cn --arg parent "$first" '{title:"Second",description:"  ",board:"work",stages:["intake"],parentWorkItemId:$parent}')"
    second=$(jq -er '.workItem.id' "$root/$mode.second.json")
    second_work=$(jq -er '.workItem.workItemId' "$root/$mode.second.json")
    [[ $second != "$second_work" && $(version "$project") != "$again" ]]
    post "$mode" portable-is-not-parent "$url" 400 "$(jq -cn --arg id "$first_work" '{title:"Refused",board:"work",parentWorkItemId:$id}')"
    jq -e '. == {error:"invalid_work_item_relation",message:"Related work item not found in this project."}' "$root/$mode.portable-is-not-parent.json"
    curl -fsS --max-time 8 "$base$url" > "$root/$mode.read.json"
    jq -e --arg first "$first" --arg second "$second" '[.workItems[].id]|sort == ([$first,$second]|sort)' "$root/$mode.read.json"
    jq -e '.workItem | .title == "File first" and .description == "exact words" and .revision == 2 and
        .stageHistory == [{stage:"intake", enteredAt:.createdAt, by:"local"}] and .externalSource == null and
        .sessions == {work:{sessionId:"synthetic-session",branch:"fixture/first",threadId:"fixture-thread",startedBy:"local"}} and
        (.metadata | del(.intakeRouteId)) == {cardNumber:1,tag:"hello"} and
        (.metadata.intakeRouteId | test("^[0-9a-f-]{36}$"))' "$root/$mode.first.json"
    jq -e --arg first "$first" '.workItem | .metadata.cardNumber == 2 and .parentWorkItemId == $first
        and .parentBoardItemId == $first and .workItem.parentWorkItemId == null and .description == null' "$root/$mode.second.json"
    snapshot "$project" > "$root/$mode.storage.json"
    jq -e '.sourceCount == 0 and (.cards|length) == 2 and ([.cards[].same_filing] == [false,true]) and
        ([.ledger[].evaluated] == [true,true]) and ([.ledger[].deferred] == [0,0]) and
        (all(.ledger[]; .result == {status:"accepted", itemId:.card_id, revision:(if .number == 1 then 2 else 1 end), stage:"intake", decisions:[]})) and
        (all(.audit[]; .actor_type == "human" and .actor_id == "local" and .action == "factory.work_item.created" and
                       .metadata.stages == ["intake"] and .metadata.externalSource == null and
                       .context.location == "192.0.2.90")) and (.audit|length) == 2' "$root/$mode.storage.json"
    post "$mode" facts-card "$url" 200 '{"title":"Facts","metadata":{"labels":["bug"],"assignees":["ada"],"author":"ada","key":"ext-1","state":"open","authorTrusted":true}}'
    facts_card=$(jq -er '.workItem.id' "$root/$mode.facts-card.json")
    facts_work=$(jq -er '.workItem.workItemId' "$root/$mode.facts-card.json")
    facts_route=$(jq -er '.workItem.metadata.intakeRouteId' "$root/$mode.facts-card.json")
    ids=$(jq -cn --arg card1 "$first" --arg card2 "$second" --arg work1 "$first_work" --arg work2 "$second_work" \
        --arg project "$project" --arg route "$(jq -er '.workItem.metadata.intakeRouteId' "$root/$mode.first.json")" \
        --arg facts "$facts_card" --arg facts_work "$facts_work" --arg facts_route "$facts_route" \
        '{($facts):"facts-card",($facts_work):"facts-work",($facts_route):"facts-route",($card1):"card-1",($card2):"card-2",($work1):"work-1",($work2):"work-2",($project):"project",($route):"intake-route"}')
    for part in first second storage facts-card; do
        jq -S --argjson ids "$ids" 'walk(
            if type == "object" then del(.createdAt,.updatedAt,.changedAt,.enteredAt)
            elif type == "string" then ($ids[.] // (if startswith("work-item:") then (split(":") | "work-item:" + $ids[.[1]] + ":" + .[2]) else . end))
            else . end)' "$root/$mode.$part.json" > "$root/$mode.$part.normalized"
    done
    curl -fsS --max-time 8 "$base$projects/$project/boards" > /dev/null
    curl -fsS --max-time 8 "$base$projects/$project/intake-routes" > /dev/null
    post "$mode" custom-board "$projects/$project/boards" 201 \
        '{"key":"qa-board","name":"QA board","description":null,"phases":[{"key":"start","name":"Start","kind":"resting","nextPhases":["finish"]},{"key":"finish","name":"Finish","kind":"terminal","nextPhases":[]}]}'
    post "$mode" custom-card "$url" 200 '{"title":"Custom board manual","board":"qa-board"}'
    jq -e '.workItem.board == "qa-board" and .workItem.stages == ["start"] and
        .workItem.stageHistory == [{stage:"start",enteredAt:.workItem.createdAt,by:"local"}] and
        .workItem.revision == 1 and .workItem.externalSource == null' "$root/$mode.custom-card.json"
    loose "$root/$mode.custom-card.json" > "$root/$mode.custom-card.normalized"
}

loose() {
    jq -S 'walk(if type == "object" then del(.createdAt,.updatedAt,.changedAt,.enteredAt,.occurredAt,.syncedAt) else . end)' "$1" |
        perl -pe 's{([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})}{"<uuid-".($m{$1} //= ++$n).">"}ge'
}
snapshot_mismatch() {
    local project=$1
    sql <<SQL
SELECT jsonb_build_object(
    'cards',(SELECT jsonb_agg(to_jsonb(b) - ARRAY['created_at','updated_at','changed_at','stage_history']) FROM factory_board_items b
        WHERE b.org_id='local' AND b.factory_project_id='$project'),
    'works',(SELECT jsonb_agg(to_jsonb(w) - ARRAY['created_at','updated_at']) FROM factory_work_items w
        WHERE w.org_id='local' AND w.factory_project_id='$project'),
    'sources',(SELECT jsonb_agg(to_jsonb(s) - ARRAY['created_at','updated_at','synced_at']) FROM factory_work_item_sources s
        WHERE s.org_id='local' AND s.factory_project_id='$project'),
    'audit',(SELECT jsonb_agg(to_jsonb(a) - ARRAY['id','occurred_at'] ORDER BY a.action, a.context::jsonb->>'userAgent') FROM audit_events a
        WHERE a.org_id='local' AND a.factory_project_id='$project' AND a.action LIKE 'factory.work_item.%')
);
SQL
}
mismatch() {
    local mode=$1 kind=$2 project url seed seed_work update
    case $kind in
        integration) update="integration_id='gitlab'" ;;
        type) update="source_type='pull-request'" ;;
        workspace) update="workspace_id='ws-fixture'" ;;
        external-id) update="external_id='issue:github:410:issue:99'" ;;
    esac
    post "$mode" "$kind-project" "$projects" 201 "{\"name\":\"Source mismatch $kind\"}"
    project=$(jq -er '.project.id' "$root/$mode.$kind-project.json")
    url="$projects/$project/work-items"
    post "$mode" "$kind-seed" "$url" 200 '{"title":"Seed","board":"work","stages":["intake"],"metadata":{"githubRepositoryId":410,"githubIssueNumber":52},"externalSource":{"integrationId":"github","type":"issue","externalId":"github:410:issue:52","url":"https://github.com/omp-fixture/repo/issues/52"}}'
    seed=$(jq -er '.workItem.id' "$root/$mode.$kind-seed.json")
    seed_work=$(jq -er '.workItem.workItemId' "$root/$mode.$kind-seed.json")
    sql -c "UPDATE factory_work_item_sources SET $update WHERE org_id='local' AND factory_project_id='$project' AND work_item_id='$seed_work'"
    post "$mode" "$kind-reuse" "$url" 200 '{"title":"Reused title","description":"reused","board":"work","metadata":{"githubRepositoryId":410,"githubIssueNumber":52,"labels":["bug"]},"externalSource":{"integrationId":"github","type":"issue","externalId":"github:410:issue:52","url":"https://github.com/omp-fixture/repo/issues/52"}}'
    jq -e --arg seed "$seed" '.workItem.id == $seed' "$root/$mode.$kind-reuse.json" >/dev/null
    snapshot_mismatch "$project" > "$root/$mode.$kind.storage.json"
    loose "$root/$mode.$kind-reuse.json" > "$root/$mode.$kind-reuse.normalized"
    loose "$root/$mode.$kind.storage.json" > "$root/$mode.$kind.storage.normalized"
}
issues() {
    local mode=$1 kind project url request first part
    for kind in integration type workspace external-id; do mismatch "$mode" "$kind"; done
    for kind in beads jira linear incidentio gitlab; do
        post "$mode" "$kind-project" "$projects" 201 "{\"name\":\"Issue from $kind\"}"
        project=$(jq -er '.project.id' "$root/$mode.$kind-project.json")
        url="$projects/$project/work-items"
        request=$(jq -cn --arg kind "$kind" '{title:"[vb-123] Work",description:"Fixture",board:"work",
            externalSource:{integrationId:$kind,type:"issue",externalId:($kind+":vb-123")}}')
        post "$mode" "$kind-file" "$url" 200 "$request"
        first=$(jq -er '.workItem.id' "$root/$mode.$kind-file.json")
        post "$mode" "$kind-reuse" "$url" 200 "$(jq -c '.title="Updated" | .metadata={
            identifier:"ISSUE-123",state:"open",labels:["bug"],author:"fixture",tag:"local"}' <<<"$request")"
        jq -e --arg id "$first" '.workItem.id == $id and .workItem.title == "Updated"' "$root/$mode.$kind-reuse.json"
        snapshot_mismatch "$project" > "$root/$mode.$kind.storage.json"
        jq -e --arg kind "$kind" '(.cards|length)==1 and (.works|length)==1 and (.sources|length)==1
            and .sources[0].provider==$kind and .sources[0].source_key==($kind+":issue:"+$kind+":vb-123")' "$root/$mode.$kind.storage.json"
        for part in file reuse; do loose "$root/$mode.$kind-$part.json" > "$root/$mode.$kind-$part.normalized"; done
        loose "$root/$mode.$kind.storage.json" > "$root/$mode.$kind.storage.normalized"
    done
    post "$mode" bead-project "$projects" 201 '{"name":"Native Beads lane"}'
    project=$(jq -er '.project.id' "$root/$mode.bead-project.json")
    url="$projects/$project/work-items"
    post "$mode" bead "$url" 200 '{"title":"[vb-456] Native issue","description":"Synthetic Beads task","board":"work","externalSource":{"integrationId":"beads","type":"issue","externalId":"beads:vb-456"}}'
    first=$(jq -er '.workItem.id' "$root/$mode.bead.json")
    request='{"board":"work","stage":"planning","expectedRevision":1,"requestId":"8b000000-0000-4000-8000-000000000012","cause":"velvet feeder dispatched vb-456"}'
    post "$mode" plan "$url/$first/transition" 200 "$request"
    post "$mode" retry "$url/$first/transition" 200 "$request"
    jq -e --arg id "$first" '.result | .status=="accepted" and .itemId==$id and .stage=="planning"
        and .revision==2 and (.decisions|length)==1 and .decisions[0].skillName=="factory-plan"' "$root/$mode.plan.json"
    diff -u <(jq -S . "$root/$mode.plan.json") <(jq -S . "$root/$mode.retry.json")
    loose "$root/$mode.plan.json" > "$root/$mode.plan.normalized"
    [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions WHERE factory_project_id='$project' AND work_item_id='$first'") == 1 ]]

    post "$mode" multi-stage-project "$projects" 201 '{"name":"Multi-stage transition"}'
    project=$(jq -er '.project.id' "$root/$mode.multi-stage-project.json")
    url="$projects/$project/work-items"
    post "$mode" multi-stage-seed "$url" 200 '{"title":"Multi-stage transition","board":"work"}'
    first=$(jq -er '.workItem.id' "$root/$mode.multi-stage-seed.json")
    sql -c "WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS now)
        UPDATE factory_board_items b SET stages='[\"intake\",\"planning\"]'::jsonb, revision=2,
            stage_history=b.stage_history || jsonb_build_array(jsonb_build_object('stage','planning','enteredAt',stamp.now,'by','local')),
            updated_at=stamp.now FROM stamp
        WHERE b.org_id='local' AND b.factory_project_id='$project' AND b.id='$first'::uuid"
    post "$mode" multi-stage-cancel "$url/$first/transition" 422 \
        '{"board":"work","stage":"canceled","expectedRevision":2,"requestId":"8b000000-0000-4000-8000-000000000013","cause":"move multi-stage card to canceled"}'
    jq -e --arg id "$first" '.result | .status=="rejected" and .itemId==$id and
        .code=="invalid_transition" and
        .reason=="The work item does not have one canonical phase on the requested board."' \
        "$root/$mode.multi-stage-cancel.json"
    curl -fsS --max-time 8 "$base$url" > "$root/$mode.multi-stage-readback.json"
    jq -e --arg id "$first" '(.cursor | test("^[0-9]{13}$")) and
        any(.workItems[]; .id==$id and .stages==["intake","planning"] and
        .revision==2 and [.stageHistory[].stage]==["intake","planning"])' \
        "$root/$mode.multi-stage-readback.json"
    [[ $(sql -c "SELECT count(*) FROM factory_rule_ingress i
        JOIN factory_rule_evaluations e ON e.ingress_id=i.id::text
        JOIN audit_events a ON a.factory_project_id=i.factory_project_id AND a.metadata->>'transitionId'=i.result->>'transitionId'
        WHERE i.factory_project_id='$project' AND i.identity='human:local:8b000000-0000-4000-8000-000000000013'
        AND i.result->>'itemId'='$first' AND i.result->>'code'='invalid_transition'
        AND a.action='factory.work_item.transition_rejected'") == 1 ]]
    loose "$root/$mode.multi-stage-cancel.json" > "$root/$mode.multi-stage-cancel.normalized"
    loose "$root/$mode.multi-stage-readback.json" | jq 'del(.cursor)' > "$root/$mode.multi-stage-readback.normalized"
}

start original env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
inspect original
issues original
stop
start native env SCARLETT_TURN_PROVIDER_URL=http://127.0.0.1:1/v1 SCARLETT_TURN_MODEL=fixture "$native"
inspect native
issues native
stop
for kind in beads jira linear incidentio gitlab; do
    diff -u "$root/original.$kind-file.normalized" "$root/native.$kind-file.normalized"
done
for kind in integration type workspace external-id beads jira linear incidentio gitlab; do
    diff -u "$root/original.$kind-reuse.normalized" "$root/native.$kind-reuse.normalized"
    diff -u "$root/original.$kind.storage.normalized" "$root/native.$kind.storage.normalized"
done
for part in first second storage facts-card custom-card plan multi-stage-cancel multi-stage-readback; do diff -u "$root/original.$part.normalized" "$root/native.$part.normalized"; done
[[ ! -s $root/native.journal ]]
printf 'HTTP refusal, split-card, parent relation, entry receipt, audit, and immediate-read comparisons matched. Evidence: %s\n' "$root"
