#!/usr/bin/env bash
# Compare original and native Route Again fill-only refresh for a canonical Jira origin.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 2)); then
    printf 'usage: %s <Mastra lab> <native binary>\n' "$0" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ||
      ! -x $2 ]]; then
    printf 'Use the disposable Scarlett parity database and provide an executable native binary.\n' >&2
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
native=$(realpath -e -- "$2")
proof=$(mktemp -d "${TMPDIR:-/tmp}/route-again-canonical-jira.XXXXXX")
printf 'Canonical Jira Route Again evidence: %s\n' "$proof"
export TZ=UTC PGOPTIONS='-c timezone=UTC' FACTORY_INTAKE_EVALUATOR=route-list
base=http://127.0.0.1:43933
port=43933
project=e3100000-0000-4000-8000-000000000001
decision_prefix=e3190001-0000-4000-8000-00000000040
fixture=$source_dir/factory-intake-route-again-canonical-jira-fixtures.sql
setsid_bin=$(command -v setsid)
server=
mode=
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
trap stop EXIT
start() {
    mode=$1
    if [[ $mode == native ]]; then
        PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes PORT=$port "$setsid_bin" "$native" \
            >> "$proof/native.log" 2>&1 &
    else
        PORT=$port "$setsid_bin" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev >> "$proof/original.log" 2>&1 &
    fi
    server=$!
    for ((attempt=0; attempt<150; attempt++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$server" 2>/dev/null || break
        sleep .2
    done
    cat "$proof/$mode.log" >&2
    return 1
}
state() {
    sql <<'SQL'
SELECT jsonb_build_object(
    'card', (SELECT jsonb_build_object('id',b.id,'board',b.board,'stages',b.stages,
        'stageHistory',b.stage_history,'metadata',b.metadata,'revision',b.revision,
        'createdAt',b.created_at,'updatedAt',b.updated_at,'changedAt',b.changed_at)
        FROM factory_board_items b WHERE b.id::text='e3120000-0000-4000-8000-000000000401'),
    'work', (SELECT jsonb_build_object('id',w.id,'title',w.title,'revision',w.revision,
        'createdAt',w.created_at,'updatedAt',w.updated_at)
        FROM factory_work_items w WHERE w.id::text='e3110000-0000-4000-8000-000000000401'),
    'source', (SELECT jsonb_build_object('id',s.id,'provider',s.provider,'integrationId',s.integration_id,
        'sourceType',s.source_type,'externalId',s.external_id,'sourceKey',s.source_key,'key',s.key,'url',s.url,
        'state',s.state,'labels',s.labels,'author',s.author,'metadata',s.metadata,'role',s.role,
        'revision',s.revision,'createdAt',s.created_at,'updatedAt',s.updated_at,'syncedAt',s.synced_at)
        FROM factory_work_item_sources s WHERE s.id::text='e3130000-0000-4000-8000-000000000401'),
    'decisions', (SELECT jsonb_agg(jsonb_build_object('id',d.id,'outcome',d.outcome,
        'resolvedAt',d.resolved_at,'resolvedBy',d.resolved_by) ORDER BY d.id)
        FROM factory_intake_decisions d WHERE d.org_id='local'
            AND d.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND d.source_key='canonical-jira-fill-only'),
    'receipts', (SELECT jsonb_agg(jsonb_build_object('status',d.status,'attempts',d.attempts,
        'leaseCleared',d.lease_owner IS NULL AND d.lease_expires_at IS NULL,
        'failure',d.failure_code,'error',d.last_error,
        'decision',d.decision - 'idempotencyKey',
        'accepted',EXISTS(SELECT FROM factory_rule_evaluations e
            JOIN factory_rule_ingress i ON i.id::text=e.ingress_id
            WHERE e.id::text=d.evaluation_id AND i.identity=d.idempotency_key
                AND i.result->>'status'='accepted' AND i.result->'decisions'=jsonb_build_array(d.decision))
        ) ORDER BY d.idempotency_key)
        FROM factory_deferred_decisions d WHERE d.idempotency_key LIKE
            'intake-route-again:e3190001-0000-4000-8000-00000000040%'),
    'boardVersions', (SELECT v.version FROM factory_board_versions v
        WHERE v.org_id='local' AND v.factory_project_id='e3100000-0000-4000-8000-000000000001'),
    'childIngress', (SELECT count(*) FROM factory_rule_ingress i
        WHERE i.org_id='local' AND i.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND i.identity LIKE 'decision:intake-route-again:e3190001-0000-4000-8000-00000000040%'),
    'movedAudits', (SELECT count(*) FROM audit_events a
        WHERE a.org_id='local' AND a.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND a.action='factory.work_item.stage_moved'));
SQL
}
parked_state() {
    sql <<'SQL'
SELECT jsonb_build_object(
    'card', (SELECT jsonb_build_object('id',b.id,'board',b.board,'stages',b.stages,
        'stageHistory',b.stage_history,'metadata',b.metadata,'revision',b.revision,
        'changedAt',b.changed_at)
        FROM factory_board_items b WHERE b.id::text='e3120000-0000-4000-8000-000000000402'),
    'work', (SELECT jsonb_build_object('id',w.id,'title',w.title,'revision',w.revision)
        FROM factory_work_items w WHERE w.id::text='e3110000-0000-4000-8000-000000000402'),
    'source', (SELECT jsonb_build_object('id',s.id,'provider',s.provider,'integrationId',s.integration_id,
        'sourceType',s.source_type,'externalId',s.external_id,'sourceKey',s.source_key,'key',s.key,'url',s.url,
        'labels',s.labels,'author',s.author,'metadata',s.metadata,'role',s.role,'revision',s.revision,
        'updatedAt',s.updated_at,'syncedAt',s.synced_at)
        FROM factory_work_item_sources s WHERE s.id::text='e3130000-0000-4000-8000-000000000402'),
    'decision', (SELECT jsonb_build_object('outcome',d.outcome,'resolvedAt',d.resolved_at,
        'resolvedBy',d.resolved_by) FROM factory_intake_decisions d
        WHERE d.id::text='e3190001-0000-4000-8000-000000000405'),
    'receipt', (SELECT jsonb_build_object('status',d.status,'attempts',d.attempts,
        'leaseCleared',d.lease_owner IS NULL AND d.lease_expires_at IS NULL,
        'failure',d.failure_code,'error',d.last_error,
        'accepted',EXISTS(SELECT FROM factory_rule_evaluations e
            JOIN factory_rule_ingress i ON i.id::text=e.ingress_id
            WHERE e.id::text=d.evaluation_id AND i.identity=d.idempotency_key
                AND i.result->>'status'='accepted' AND i.result->'decisions'=jsonb_build_array(d.decision)))
        FROM factory_deferred_decisions d
        WHERE d.idempotency_key LIKE 'intake-route-again:e3190001-0000-4000-8000-000000000405:%'),
    'boardVersion', (SELECT v.version FROM factory_board_versions v
        WHERE v.org_id='local' AND v.factory_project_id='e3100000-0000-4000-8000-000000000001'),
    'childIngress', (SELECT count(*) FROM factory_rule_ingress i
        WHERE i.org_id='local' AND i.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND i.identity='decision:intake-route-again:e3190001-0000-4000-8000-000000000405'),
    'movedAudits', (SELECT count(*) FROM audit_events a
        WHERE a.org_id='local' AND a.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND a.action='factory.work_item.stage_moved'));
SQL
}
wait_succeeded() {
    local expected_count=$1
    for ((attempt=0; attempt<150; attempt++)); do
        if [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions WHERE idempotency_key LIKE 'intake-route-again:e3190001-0000-4000-8000-00000000040%' AND status='succeeded'") == "$expected_count" ]]; then
            return 0
        fi
        sleep .2
    done
    sql -c "SELECT idempotency_key,status,attempts,failure_code,last_error FROM factory_deferred_decisions WHERE idempotency_key LIKE 'intake-route-again:e3190001-0000-4000-8000-00000000040%'" >&2
    return 1
}
post() {
    local suffix=$1 name=$2 expected=$3 status
    local artifact=$proof/$mode.$name
    status=$(curl -sS --max-time 10 -X POST -H "Origin: $base" -H 'Content-Type: application/json' \
        --data-binary '{}' -o "$artifact.body" -w '%{http_code}' \
        "$base/web/factory/projects/$project/intake/not-routed/$decision_prefix$suffix/route-again")
    printf '%s\n' "$status" > "$artifact.status"
    if [[ $status != "$expected" ]]; then
        printf '%s: expected %s, got %s\n' "$artifact" "$expected" "$status" >&2
        cat "$artifact.body" >&2
        return 1
    fi
    jq -S . "$artifact.body" > "$artifact.json"
    if [[ $expected == 202 ]]; then
        jq -e --arg route "$route" '. == {status:"queued",boardKey:"work",phaseKey:"landing",routeId:$route}' \
            "$artifact.json" >/dev/null
    else
        jq -e '. == {error:"intake_decision_resolved",message:"This item has been filed since."}' \
            "$artifact.json" >/dev/null
    fi
}
run_case() {
    local selected=$1
    sql -f "$fixture"
    local route
    route=$(sql -c "SELECT id FROM factory_intake_routes WHERE org_id='local' AND factory_project_id='$project' AND enabled")
    state > "$proof/$selected.before.json"
    if [[ $selected != "$mode" ]]; then start "$selected"; fi
    post 1 fill 202
    wait_succeeded 1
    state > "$proof/$selected.after-fill.json"
    jq -e '.receipts as $r | ($r|length)==1 and $r[0].status=="succeeded"' \
        "$proof/$selected.after-fill.json" >/dev/null
    post 1 resolved 409
    sql -v repeat_only=1 -f "$fixture"
    post 2 repeat 202
    wait_succeeded 2
    state > "$proof/$selected.after-repeat.json"
    sql -c "SELECT revision=4 AND synced_at>'2026-01-02'::timestamptz AND updated_at>'2026-01-02'::timestamptz FROM factory_work_item_sources WHERE id::text='e3130000-0000-4000-8000-000000000401'" | grep -qx t
    sql -c "SELECT revision=7 AND changed_at>'2026-01-02'::timestamptz FROM factory_board_items WHERE id::text='e3120000-0000-4000-8000-000000000401'" | grep -qx t
    jq -e -s '.[0].boardVersions!=.[1].boardVersions and .[1].boardVersions==.[2].boardVersions
        and .[0].childIngress==0 and all(.[]; .childIngress==0 and .movedAudits==0)' \
        "$proof/$selected.before.json" "$proof/$selected.after-fill.json" \
        "$proof/$selected.after-repeat.json" >/dev/null
    parked_state > "$proof/$selected.parked-before.json"
    post 5 parked 202
    wait_succeeded 3
    parked_state > "$proof/$selected.parked-after.json"
    jq -e '.card.board=="work" and .card.stages==["parked"] and .card.stageHistory==[]
        and .card.revision==8 and .work.title=="Existing parked Jira card" and .work.revision==5
        and .source.provider=="jira" and .source.integrationId=="jira" and .source.role=="origin"
        and .source.key=="OPS-402" and .source.url=="https://example.invalid/retained-parked"
        and .source.metadata.legacyFact==true
        and .decision.outcome=="not_routed" and .decision.resolvedAt!=null
        and .decision.resolvedBy=="factory-rule-dispatcher"
        and .receipt.accepted and .receipt.status=="succeeded" and .receipt.attempts==1
        and .receipt.leaseCleared and .receipt.failure==null and .receipt.error==null
        and .childIngress==0 and .movedAudits==0' "$proof/$selected.parked-after.json" >/dev/null
    stop
    jq -e '.source.provider=="jira" and .source.integrationId=="jira" and .source.role=="origin"
        and .source.revision==4 and .source.key=="OPS-401" and .source.state==null
        and .source.url=="https://example.invalid/retained"
        and .source.labels==["new-label","named-label"] and .source.author=="arrival-bot"
        and .source.metadata=={"key":"OPS-401","project":"OPS","legacyFact":true,"identifier":"OPS-401",
            "state":null,"author":"arrival-bot","labels":["new-label",{"name":"named-label"}],"creator":"arrival-bot"}
        and .card.board=="work" and .card.stages==["landing"] and .card.stageHistory==[]
        and .card.revision==7 and .work.title=="Existing canonical Jira card" and .work.revision==4
        and (.decisions|length==2 and all(.[];.outcome=="not_routed" and .resolvedAt!=null and .resolvedBy=="factory-rule-dispatcher"))
        and (.receipts|length==2 and all(.[];.accepted and .status=="succeeded" and .attempts==1
            and .leaseCleared and .failure==null and .error==null))' \
        "$proof/$selected.after-repeat.json" >/dev/null
    jq -S '{card:(.card|del(.changedAt)),work,source:(.source|del(.updatedAt,.syncedAt)),decisions:(.decisions|map(del(.resolvedAt))),receipts,childIngress,movedAudits}' \
        "$proof/$selected.after-repeat.json" > "$proof/$selected.normalized.json"
}
start original
if [[ $(sql -c "SELECT EXISTS(SELECT FROM factory_projects WHERE id::text LIKE 'e3100000-%')") != f ]]; then
    printf 'Use a fresh database without intake fixtures.\n' >&2
    exit 2
fi
sql -f "$source_dir/factory-intake-order-fixtures.sql"
run_case original
run_case native
cmp "$proof/original.normalized.json" "$proof/native.normalized.json"
for request in fill resolved repeat; do
    cmp "$proof/original.$request.status" "$proof/native.$request.status"
    cmp "$proof/original.$request.json" "$proof/native.$request.json"
done
# The second receipt has no missing provider metadata; compare every card/source field and stamp.
jq -S '{card,work,source}' "$proof/original.after-fill.json" > "$proof/original.first-entities.json"
jq -S '{card,work,source}' "$proof/original.after-repeat.json" > "$proof/original.repeat-entities.json"
cmp "$proof/original.first-entities.json" "$proof/original.repeat-entities.json"
jq -S '{card,work,source}' "$proof/native.after-fill.json" > "$proof/native.first-entities.json"
jq -S '{card,work,source}' "$proof/native.after-repeat.json" > "$proof/native.repeat-entities.json"
cmp "$proof/native.first-entities.json" "$proof/native.repeat-entities.json"
for artifact in original native; do
    jq -S '{card:(.card|del(.changedAt)),work,source:(.source|del(.updatedAt,.syncedAt)),decision:(.decision|del(.resolvedAt)),receipt,childIngress,movedAudits}' \
        "$proof/$artifact.parked-after.json" > "$proof/$artifact.parked-normalized.json"
done
cmp "$proof/original.parked-normalized.json" "$proof/native.parked-normalized.json"
cmp "$proof/original.parked.status" "$proof/native.parked.status"
cmp "$proof/original.parked.json" "$proof/native.parked.json"
printf 'PASS canonical Jira fill-only refresh, initial-stage and parked-stage Route Again, repeated no-missing refresh, resolved 409, and matching original/native snapshots: %s\n' "$proof"
