#!/usr/bin/env bash
# Capture the shipped dispatcher's result when a rule changes after Route Again accepts the request.
set -euo pipefail
if (($# != 1)); then
    printf 'usage: %s <isolated-scarlett-with-dependencies>\n' "$0" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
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
proof=$(mktemp -d "$lab/factory-intake-route-again-live-rules.XXXXXX")
printf 'Route Again live-rules recording: %s\n' "$proof"
project=e3100000-0000-4000-8000-000000000001
arrival=e3190001-0000-4000-8000-000000000001
source_key=route-again-live-rule-change
base=http://127.0.0.1:43931
endpoint=$base/web/factory/projects/$project/intake/not-routed/$arrival/route-again
export TZ=UTC PGOPTIONS='-c timezone=UTC' FACTORY_INTAKE_EVALUATOR=route-list
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
server=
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
    printf 'Timed out waiting for %s. See %s\n' "$check" "$proof/original.log" >&2
    return 1
}
healthy() { curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; }
serve() {
    PORT=${base##*:} setsid npm --prefix "$lab" run dev >> "$proof/original.log" 2>&1 &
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
        AND starts_with(NEW.idempotency_key, 'intake-route-again:e3190001-0000-4000-8000-000000000001:') THEN
        NEW.available_at := statement_timestamp() + interval '1 hour';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER parity_hold_route_again BEFORE INSERT ON factory_deferred_decisions
    FOR EACH ROW EXECUTE FUNCTION parity_hold_route_again();
COMMIT;
SQL
hold_installed=yes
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
