#!/usr/bin/env bash
# Compare deferred Route Again when rules change, a fresh source files, or a Jira alias is kept.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# < 1 || $# > 2)); then
    printf 'usage: %s <isolated-scarlett-with-dependencies> [<absolute-native-dev-binary>]\n' "$0" >&2
    exit 2
fi
if (($# == 2)) && { [[ $2 != /* ]] || [[ ! -x $2 ]]; }; then
    printf 'Native dev binary must be an executable absolute path.\n' >&2
    exit 2
fi
native_binary=${2:-}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run against a fresh disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
lab=$(realpath -e -- "$1")
proof=$(mktemp -d "${TMPDIR:-$lab}/factory-intake-route-again-live-rules.XXXXXX")
printf 'Route Again live-rules recording: %s\n' "$proof"
project=e3100000-0000-4000-8000-000000000001
arrival=e3190001-0000-4000-8000-000000000001
source_key=route-again-live-rule-change
base=http://127.0.0.1:43931
endpoint=$base/web/factory/projects/$project/intake/not-routed/$arrival/route-again
positive_project=$project
positive_arrival=e3190001-0000-4000-8000-000000000002
positive_source_key=route-again-positive-jira-arrival
export TZ=UTC PGOPTIONS='-c timezone=UTC' FACTORY_INTAKE_EVALUATOR=route-list
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
setsid_bin=$(command -v setsid)
server=
server_log=
native_mode=no
hold_installed=no
stop() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
cleanup() {
    local status=$?
    stop
    if [[ $hold_installed == yes ]]; then
        sql <<'SQL' || status=1
BEGIN;
DROP TRIGGER parity_hold_route_again ON factory_deferred_decisions;
DROP FUNCTION parity_hold_route_again();
COMMIT;
SQL
    fi
    exit "$status"
}
trap cleanup EXIT
wait_for() {
    local check=$1
    for ((attempt=0; attempt<120; attempt++)); do
        if "$check"; then return 0; fi
        if ! kill -0 "$server" 2>/dev/null; then break; fi
        sleep .1
    done
    printf 'Timed out waiting for %s. See %s\n' "$check" "$server_log" >&2
    return 1
}
healthy() { curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; }
serve() {
    if [[ -n $native_binary && $native_mode == yes ]]; then
        server_log=$proof/native.log
        PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes PORT=${base##*:} "$setsid_bin" "$native_binary" \
            >> "$proof/native.log" 2>&1 &
    else
        server_log=$proof/original.log
        PORT=${base##*:} "$setsid_bin" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev >> "$proof/original.log" 2>&1 &
    fi
    server=$!
    wait_for healthy
}
post() {
    local name=$1 expected=$2 status
    status=$(curl -sS --max-time 10 -X POST -H "Origin: $base" -H 'Content-Type: application/json' \
        -A 'IntakeRouteAgainParity/1.0' --data-binary 'body is ignored' \
        -o "$proof/$name.body" -w '%{http_code}' "$endpoint")
    printf '%s\n' "$status" > "$proof/$name.status"
    if [[ $status != "$expected" ]]; then
        printf '%s: expected %s, got %s\n' "$name" "$expected" "$status" >&2
        cat -- "$proof/$name.body" >&2
        return 1
    fi
}
serve
if [[ $(sql -c "SELECT EXISTS(SELECT FROM factory_projects WHERE id::text LIKE 'e3100000-%')") != f ]]; then
    printf 'Use a fresh database without intake fixtures.\n' >&2
    exit 2
fi
sql -f "$source_dir/factory-intake-order-fixtures.sql"
# Delay the specific receipt at insert time so the rule change cannot race the claim.
sql -v project="$project" -v arrival="$arrival" -v source_key="$source_key" <<'SQL'
BEGIN;
UPDATE factory_intake_routes SET enabled = (name = 'Issue only to Alpha'),
    phase_key = CASE WHEN name = 'Issue only to Alpha' THEN 'landing' ELSE phase_key END
    WHERE org_id = 'local' AND factory_project_id = :'project';
UPDATE factory_intake_route_locks SET intake_order = '["alpha","work","zebra","new"]',
    intake_order_origin = 'explicit' WHERE org_id = 'local' AND factory_project_id = :'project';
INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome,
    evaluator, source_key, title, arrival, decided_at)
VALUES (:'arrival'::uuid, 'local', :'project', 'isolated-live-rules', 'not_routed', 'intake-order',
    :'source_key', 'Rule changes before dispatch', jsonb_build_object(
        'type','upsertLinkedWorkItem','source','jira-issue','sourceKey',:'source_key',
        'title','Rule changes before dispatch','idempotencyKey','isolated-live-rules',
        'board','work','stage','landing','url',NULL::text,'metadata','{"project":"OPS","key":"TEAM-71"}'::jsonb),
    statement_timestamp());
CREATE FUNCTION parity_hold_route_again() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.org_id = 'local' AND NEW.factory_project_id = 'e3100000-0000-4000-8000-000000000001'
        AND (starts_with(NEW.idempotency_key, 'intake-route-again:e3190001-0000-4000-8000-000000000001:')
            OR starts_with(NEW.idempotency_key, 'intake-route-again:e3190001-0000-4000-8000-000000000002:')
            OR NEW.idempotency_key ~ '^intake-route-again:e3190001-0000-4000-8000-00000000030[1-3]:') THEN
        NEW.available_at := statement_timestamp() + interval '1 hour';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER parity_hold_route_again BEFORE INSERT ON factory_deferred_decisions
    FOR EACH ROW EXECUTE FUNCTION parity_hold_route_again();
COMMIT;
SQL
hold_installed=yes
if [[ -n $native_binary ]]; then
    stop
    native_mode=yes
    serve
fi
route=$(sql -c "SELECT id FROM factory_intake_routes WHERE org_id='local' AND factory_project_id='$project' AND enabled")
post accepted 202
jq -e --arg route "$route" '. == {status:"queued", boardKey:"alpha", phaseKey:"landing", routeId:$route}' "$proof/accepted.body" >/dev/null
attempt_prefix=intake-route-again:$arrival:
receipt=$(sql -c "SELECT idempotency_key FROM factory_deferred_decisions WHERE org_id='local' AND factory_project_id='$project'
    AND starts_with(idempotency_key, '$attempt_prefix') AND status='pending' AND attempts=0")
[[ $receipt == "$attempt_prefix"* ]]
sql -c "UPDATE factory_intake_routes SET enabled=false WHERE org_id='local' AND factory_project_id='$project' AND id='$route'"
post refused_after_rule_change 422
jq -e '. == {error:"intake_not_routed",
    message:"No board\u0027s intake rules match it (checked Alpha, Work renamed, Zebra, New team)."}' \
    "$proof/refused_after_rule_change.body" >/dev/null
# SQL updates do not notify the idle dispatcher. Restart to exercise its normal durable wake.
stop
sql -v receipt="$receipt" <<'SQL'
UPDATE factory_deferred_decisions SET available_at = statement_timestamp() WHERE idempotency_key = :'receipt';
SQL
serve
settled() {
    [[ $(sql -c "SELECT status FROM factory_deferred_decisions WHERE idempotency_key='$receipt'") == succeeded ]]
}
wait_for settled || {
    sql -c "SELECT status, attempts, failure_code, last_error FROM factory_deferred_decisions WHERE idempotency_key='$receipt'" >&2
    exit 1
}
sql -v project="$project" -v arrival="$arrival" -v receipt="$receipt" -v source_key="$source_key" > "$proof/dispatch.json" <<'SQL'
SELECT jsonb_build_object(
    'receiptCount', (SELECT count(*) FROM factory_deferred_decisions WHERE org_id='local' AND factory_project_id=:'project'
        AND starts_with(idempotency_key, 'intake-route-again:' || :'arrival' || ':')),
    'effect', (SELECT jsonb_build_object('status',status,'attempts',attempts,'leaseCleared',lease_owner IS NULL)
        FROM factory_deferred_decisions WHERE idempotency_key=:'receipt'),
    'history', (SELECT jsonb_build_object('outcome', outcome, 'evaluator', evaluator, 'board', board_key,
            'route',route_id,'sourceKey',h.source_key,'arrivalMatches',h.arrival=d.decision,'resolved',resolved_at IS NOT NULL)
        FROM factory_intake_decisions h JOIN factory_deferred_decisions d
        USING (org_id, factory_project_id, idempotency_key) WHERE h.idempotency_key=:'receipt'),
    'originalResolved', (SELECT resolved_at IS NOT NULL FROM factory_intake_decisions WHERE id=:'arrival'::uuid),
    'cardCount', (SELECT count(*) FROM factory_work_items WHERE org_id='local' AND factory_project_id=:'project'
        AND title='Rule changes before dispatch'));
SQL
jq -e --arg key "$source_key" '. == {
    receiptCount:1, effect:{status:"succeeded", attempts:1, leaseCleared:true},
    history:{outcome:"not_routed", evaluator:"intake-order", board:null, route:null, sourceKey:$key,
        arrivalMatches:true, resolved:false}, originalResolved:false, cardCount:0
}' "$proof/dispatch.json" >/dev/null || { cat -- "$proof/dispatch.json" >&2; exit 1; }
printf 'PASS Route Again queued under the old rule, re-evaluated the changed rule at dispatch and retained an unresolved arrival without filing a card.\n'
# A separately stored Jira arrival exercises a successful custom-phase filing, not a controller phase.
sql -v project="$positive_project" -v arrival="$positive_arrival" -v source_key="$positive_source_key" <<'SQL'
BEGIN;
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name,
    kind, runner, next_phases, auto_start, tools)
SELECT gen_random_uuid(), org_id, factory_project_id, 'alpha', 'cold', 2, 'Cold', 'resting',
    NULL, '[]'::jsonb, false, NULL
FROM factory_boards WHERE org_id='local' AND factory_project_id=:'project' AND board_key='alpha';
UPDATE factory_intake_routes SET phase_key='cold', enabled=true
WHERE org_id='local' AND factory_project_id=:'project' AND name='Issue only to Alpha';
INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome,
    evaluator, source_key, title, arrival, decided_at)
VALUES (:'arrival'::uuid, 'local', :'project', 'isolated-positive-arrival', 'not_routed', 'intake-order',
    :'source_key', 'Stored Jira arrival', jsonb_build_object(
        'type','upsertLinkedWorkItem','source','jira-issue','sourceKey',:'source_key',
        'title','Stored Jira arrival','idempotencyKey','isolated-positive-arrival',
        'board','work','stage','landing','url','https://example.invalid/browse/OPS-72',
        'metadata','{"project":"OPS","key":"OPS-72","labels":["ready"],"creator":"casey"}'::jsonb),
    statement_timestamp());
COMMIT;
SQL
stop
serve
endpoint=$base/web/factory/projects/$positive_project/intake/not-routed/$positive_arrival/route-again
post positive_accepted 202
post repeated_accepted 202
positive_route=$(sql -c "SELECT id FROM factory_intake_routes WHERE org_id='local' AND factory_project_id='$positive_project' AND enabled AND name='Issue only to Alpha'")
jq -e --arg route "$positive_route" '. == {status:"queued", boardKey:"alpha", phaseKey:"cold", routeId:$route}' \
    "$proof/positive_accepted.body" >/dev/null
cmp "$proof/positive_accepted.body" "$proof/repeated_accepted.body"
positive_prefix=intake-route-again:$positive_arrival:
pending_positive=$(sql -c "SELECT idempotency_key FROM factory_deferred_decisions WHERE org_id='local'
    AND factory_project_id='$positive_project' AND starts_with(idempotency_key, '$positive_prefix')
    AND status='pending' AND attempts=0 ORDER BY created_at,id")
mapfile -t positive_attempts <<< "$pending_positive"
[[ ${#positive_attempts[@]} == 2 ]]
board_version() {
    sql -c "SELECT version FROM factory_board_versions WHERE org_id='local' AND factory_project_id='$positive_project'"
}
while_held_version=$(board_version)
# Release one at a time: the shipped dispatcher can evaluate both against an empty board
# concurrently, which makes its decision history race even when only one card is created.
for positive_receipt in "${positive_attempts[@]}"; do
    stop
    sql -v project="$positive_project" -v receipt="$positive_receipt" <<'SQL'
UPDATE factory_deferred_decisions SET available_at = statement_timestamp()
WHERE org_id='local' AND factory_project_id=:'project' AND idempotency_key=:'receipt';
SQL
    serve
    positive_settled() {
        [[ $(sql -c "SELECT status FROM factory_deferred_decisions WHERE org_id='local'
            AND factory_project_id='$positive_project' AND idempotency_key='$positive_receipt'") == succeeded ]] &&
        [[ $(board_version) != "$while_held_version" ]] &&
        [[ $(sql -c "SELECT count(*) FROM audit_events WHERE org_id='local' AND factory_project_id='$positive_project'
             AND action='factory.work_item.stage_moved'") == 1 ]]
    }
    wait_for positive_settled || {
        sql -c "SELECT status, attempts, failure_code, last_error FROM factory_deferred_decisions
            WHERE idempotency_key='$positive_receipt'" >&2
        exit 1
    }
done
post resolved 409
jq -e '. == {error:"intake_decision_resolved",message:"This item has been filed since."}' \
    "$proof/resolved.body" >/dev/null
sql -v project="$positive_project" -v arrival="$positive_arrival" -v prefix="$positive_prefix" \
    -v source_key="$positive_source_key" -v route="$positive_route" > "$proof/positive-dispatch.json" <<'SQL'
WITH effects AS (
    SELECT * FROM factory_deferred_decisions WHERE org_id='local' AND factory_project_id=:'project'
        AND starts_with(idempotency_key, :'prefix')
), filed AS (
    SELECT h.* FROM factory_intake_decisions h JOIN effects d USING (org_id,factory_project_id,idempotency_key)
), cards AS (
    SELECT b.id::text AS id,b.board,b.stages,b.revision,b.metadata,b.stage_history,w.title,
        jsonb_build_object('provider',s.provider,'type',s.source_type,'externalId',s.external_id,
            'key',s.key,'url',s.url,'metadata',s.metadata) AS source
    FROM factory_board_items b JOIN factory_work_items w
      ON w.org_id=b.org_id AND w.factory_project_id=b.factory_project_id AND w.id::text=b.work_item_id
    JOIN factory_work_item_sources s ON s.org_id=w.org_id AND s.factory_project_id=w.factory_project_id
      AND s.work_item_id=w.id::text
    WHERE b.org_id='local' AND b.factory_project_id=:'project' AND w.title='Stored Jira arrival'
), transitions AS (
    SELECT i.* FROM factory_rule_ingress i JOIN cards b ON i.result->>'itemId'=b.id
    WHERE i.org_id='local' AND i.factory_project_id=:'project'
)
SELECT jsonb_build_object(
    'effects', (SELECT jsonb_agg(jsonb_build_object('status',status,'attempts',attempts,
        'leaseCleared',lease_owner IS NULL AND lease_expires_at IS NULL) ORDER BY id) FROM effects),
    'originalResolvedBy', (SELECT resolved_by FROM factory_intake_decisions WHERE id=:'arrival'::uuid),
    'history', (SELECT jsonb_agg(jsonb_build_object('outcome',outcome,'evaluator',evaluator,'board',board_key,
        'route',route_id,'sourceKey',source_key,'arrival',arrival,'resolved',resolved_at IS NOT NULL)) FROM filed),
    'card', (SELECT jsonb_build_object('board',board,'phases',stages,'revision',revision,
        'materializationMatches',metadata->>'factoryRuleMaterializationKey'=(SELECT idempotency_key FROM filed),
        'route',metadata->>'intakeRouteId','workTitle',title,'source',source,
        'history', (SELECT jsonb_agg(entry-'enteredAt'-'exitedAt' ORDER BY ordinal)
            FROM jsonb_array_elements(stage_history) WITH ORDINALITY AS entries(entry,ordinal))) FROM cards),
    'causalReceipts', (SELECT jsonb_agg(jsonb_build_object('status',result->>'status',
        'stage',result->>'stage','revision',(result->>'revision')::integer,'decisions',result->'decisions',
        'transitionId',result->>'transitionId',
        'rightLineage',identity='decision:'||(SELECT idempotency_key FROM filed)||':'||
            (result->>'itemId')||CASE WHEN result->>'stage'='cold' THEN ':destination' ELSE ':initial-entry' END)
        ORDER BY (result->>'revision')::integer) FROM transitions),
    'evaluationCount', (SELECT count(*) FROM factory_rule_evaluations e JOIN transitions i ON i.id::text=e.ingress_id),
    'humanAuditCount', (SELECT count(*) FROM audit_events a WHERE a.org_id='local' AND a.factory_project_id=:'project'
        AND action='factory.intake.routed_again' AND actor_type='human' AND actor_id='local'
        AND targets=jsonb_build_array(jsonb_build_object('type','intake_decision','id',:'arrival','name','Stored Jira arrival'))
        AND metadata->>'sourceKey'=:'source_key' AND metadata->>'boardKey'='alpha' AND metadata->>'routeId'=:'route'),
    'systemAudit', (SELECT jsonb_build_object('actor',actor_id,'from',metadata->>'from','to',metadata->>'to',
        'cause',metadata->>'cause','transitionMatches',metadata->>'transitionId'=
            (SELECT result->>'transitionId' FROM transitions WHERE result->>'stage'='cold'))
        FROM audit_events WHERE org_id='local' AND factory_project_id=:'project'
          AND actor_type='system' AND action='factory.work_item.stage_moved'),
    'childEffects', (SELECT count(*) FROM factory_deferred_decisions WHERE org_id='local'
        AND factory_project_id=:'project' AND NOT starts_with(idempotency_key, 'intake-route-again:')));
SQL
jq -e --arg key "$positive_source_key" --arg route "$positive_route" '. == {
    effects:[{status:"succeeded",attempts:1,leaseCleared:true},{status:"succeeded",attempts:1,leaseCleared:true}],
    originalResolvedBy:"factory-rule-dispatcher",
    history:[{outcome:"placed",evaluator:"intake-order",board:"alpha",route:$route,sourceKey:$key,arrival:null,resolved:false}],
    card:{board:"alpha",phases:["cold"],revision:2,materializationMatches:true,route:$route,workTitle:"Stored Jira arrival",
        source:{provider:"jira",type:"issue",externalId:("issue:" + $key),key:"OPS-72",
            url:"https://example.invalid/browse/OPS-72",metadata:{project:"OPS",key:"OPS-72",labels:["ready"],creator:"casey"}},
        history:[{by:"factory-rule-dispatcher",stage:"landing",exitedBy:"factory-rule-dispatcher"},
                 {by:"factory-rule-dispatcher",stage:"cold"}]},
    causalReceipts:[
        {status:"accepted",stage:"landing",revision:1,decisions:[],rightLineage:true,transitionId:.causalReceipts[0].transitionId},
        {status:"accepted",stage:"cold",revision:2,decisions:[],rightLineage:true,transitionId:.causalReceipts[1].transitionId}
    ],
    evaluationCount:2,humanAuditCount:2,
    systemAudit:{actor:"factory-rule-dispatcher",from:"landing",to:"cold",cause:"linked_item_materialized",transitionMatches:true},
    childEffects:0
} and
    (.causalReceipts|length==2 and all(.[]; (.transitionId|test("^[0-9a-f-]{36}$"))))
' "$proof/positive-dispatch.json" >/dev/null || { cat -- "$proof/positive-dispatch.json" >&2; exit 1; }
printf 'PASS Two accepted Route Again requests filed one card to Alpha/cold after restart, with one transition lineage.\n'

# Given three pre-existing Jira origins whose stored lookup key matches the arrival but whose
# projected integration id differs. One is at the proposed stage, one has moved, one is elsewhere.
sql -v project="$project" <<'SQL'
BEGIN;
UPDATE factory_intake_routes SET enabled = (name = 'Work issue fallback')
WHERE org_id = 'local' AND factory_project_id = :'project';
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position,
    name, kind, runner, next_phases, auto_start, tools)
VALUES (gen_random_uuid(), 'local', :'project', 'work', 'parked', 1,
    'Parked', 'resting', NULL, '[]'::jsonb, false, NULL);
CREATE TEMP TABLE route_again_aliases ON COMMIT DROP AS
SELECT 'e3110000-0000-4000-8000-000000000' || n AS work_id,
       'e3120000-0000-4000-8000-000000000' || n AS card_id,
       'e3190001-0000-4000-8000-000000000' || n AS decision_id,
       'legacy-' || n AS source, 'TEAM-' || n AS key, board, stage
FROM (VALUES ('301', 'work', 'parked'), ('302', 'alpha', 'landing'), ('303', 'work', 'landing'))
    AS fixture(n, board, stage);
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT work_id::uuid, 'local', :'project', 'Existing ' || key, '2026-01-01', '2026-01-02'
FROM route_again_aliases;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
    stage_history, sessions, created_by, created_at, updated_at)
SELECT card_id::uuid, 'local', :'project', work_id, board, jsonb_build_array(stage),
    '[]', '{}', 'local', '2026-01-01', '2026-01-02' FROM route_again_aliases;
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
    integration_id, source_type, external_id, source_key, labels, role, metadata, created_at, updated_at)
SELECT work_id::uuid, 'local', :'project', work_id, 'jira', 'fixture', 'issue',
    'issue:' || source, 'jira:issue:' || source, '[]', 'origin',
    jsonb_build_object('key', key, 'project', 'OPS'), '2026-01-01', '2026-01-02' FROM route_again_aliases;
INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome,
    evaluator, source_key, title, arrival, decided_at)
SELECT decision_id::uuid, 'local', :'project', source, 'not_routed', 'intake-order', source, 'New title',
    jsonb_build_object('type','upsertLinkedWorkItem','source','jira-issue','sourceKey',source,
        'title','New title','idempotencyKey',source,'board','work','stage','landing',
        'url','https://example.invalid/browse/' || key,
        'metadata',jsonb_build_object('project','OPS','key',key,'labels',jsonb_build_array('new'),'creator','bot')),
    '2026-01-03' FROM route_again_aliases;
COMMIT;
SQL
alias_route=$(sql -c "SELECT id FROM factory_intake_routes WHERE org_id='local'
    AND factory_project_id='$project' AND enabled AND name='Work issue fallback'")
alias_snapshot() {
    sql -v project="$project" <<'SQL'
SELECT jsonb_agg(jsonb_build_object('card',to_jsonb(b),'work',to_jsonb(w),'source',to_jsonb(s),
    'arrival',to_jsonb(i)) ORDER BY i.id)
FROM factory_intake_decisions i
JOIN factory_work_item_sources s USING (org_id, factory_project_id)
JOIN factory_board_items b USING (org_id, factory_project_id, work_item_id)
JOIN factory_work_items w ON w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id
    AND w.id::text = b.work_item_id
WHERE i.org_id = 'local' AND i.factory_project_id = :'project'
    AND i.id::text ~ '^e3190001-0000-4000-8000-00000000030[1-3]$'
    AND s.source_key = 'jira:issue:' || i.source_key;
SQL
}
alias_snapshot > "$proof/jira-alias-before.json"
jq -e 'length == 3 and all(.[]; .arrival.resolved_at == null and .source.integration_id != "jira")' \
    "$proof/jira-alias-before.json" >/dev/null
# When Route Again queues each arrival, the HTTP result describes the rule, not the card location.
for suffix in 301 302 303; do
    endpoint=$base/web/factory/projects/$project/intake/not-routed/e3190001-0000-4000-8000-000000000$suffix/route-again
    post "jira_alias_$suffix" 202
    jq -e --arg route "$alias_route" \
        '. == {status:"queued", boardKey:"work", phaseKey:"landing", routeId:$route}' \
        "$proof/jira_alias_$suffix.body" >/dev/null
done
stop
sql -v project="$project" <<'SQL'
UPDATE factory_deferred_decisions SET available_at = statement_timestamp()
WHERE org_id = 'local' AND factory_project_id = :'project'
    AND idempotency_key ~ '^intake-route-again:e3190001-0000-4000-8000-00000000030[1-3]:';
SQL
serve
aliases_settled() {
    [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions WHERE org_id='local'
          AND factory_project_id='$project' AND status='succeeded'
          AND idempotency_key ~ '^intake-route-again:e3190001-0000-4000-8000-00000000030[1-3]:'") == 3 ]]
}
wait_for aliases_settled
# Then the dispatcher has settled all receipts without changing cards, origin facts, or decisions.
alias_snapshot > "$proof/jira-alias-after.json"
cmp "$proof/jira-alias-before.json" "$proof/jira-alias-after.json"
sql -v project="$project" > "$proof/jira-alias-effects.json" <<'SQL'
WITH alias_receipts AS (
    SELECT * FROM factory_deferred_decisions WHERE org_id = 'local' AND factory_project_id = :'project'
      AND idempotency_key ~ '^intake-route-again:e3190001-0000-4000-8000-00000000030[1-3]:'
)
SELECT jsonb_build_object(
    'receipts', (SELECT jsonb_agg(jsonb_build_object('status', status, 'attempts', attempts,
        'leaseCleared', lease_owner IS NULL AND lease_expires_at IS NULL,
        'error', last_error, 'failure', failure_code) ORDER BY source_key) FROM alias_receipts),
    'history', (SELECT count(*) FROM factory_intake_decisions i JOIN alias_receipts d
        USING (org_id, factory_project_id, idempotency_key)),
    'childTransitions', (SELECT count(*) FROM factory_rule_ingress i JOIN alias_receipts d
        USING (org_id, factory_project_id) WHERE starts_with(i.identity, 'decision:' || d.idempotency_key || ':')),
    'movedAudits', (SELECT count(*) FROM audit_events WHERE org_id = 'local' AND factory_project_id = :'project'
        AND action = 'factory.work_item.stage_moved'),
    'humanAudits', (SELECT jsonb_agg(a.metadata->>'sourceKey' ORDER BY a.metadata->>'sourceKey')
        FROM audit_events a JOIN alias_receipts d ON d.org_id = a.org_id AND d.factory_project_id = a.factory_project_id
          AND a.metadata->>'sourceKey' = d.source_key
        WHERE a.action = 'factory.intake.routed_again' AND a.actor_type = 'human' AND a.actor_id = 'local'));
SQL
jq -e '.receipts as $receipts | ($receipts | length == 3 and all(.[];
    . == {status:"succeeded",attempts:1,leaseCleared:true,error:null,failure:null}))
    and .history == 0 and .childTransitions == 0 and .movedAudits == 1
    and .humanAudits == ["legacy-301", "legacy-302", "legacy-303"]' \
    "$proof/jira-alias-effects.json" >/dev/null
printf 'PASS Existing Jira aliases settle without changing their cards, provider facts, intake decisions, or move history.\n'
