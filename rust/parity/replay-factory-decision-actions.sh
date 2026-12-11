#!/usr/bin/env bash
# Run only against the warmed disposable database inside an unshared loopback namespace.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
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
root=$(mktemp -d "${TMPDIR:-/tmp}/decision-action-replay.XXXXXX")
printf 'Decision action replay: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
project=a1000000-0000-4000-8000-000000000001
port=43719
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
cleanup() {
    stop
    sql <<'SQL'
DROP TRIGGER IF EXISTS parity_hold_decision_dispatch ON factory_deferred_decisions;
DROP TRIGGER IF EXISTS parity_block_decision_receipt ON factory_attention_receipts;
DROP TRIGGER IF EXISTS parity_block_decision_card ON factory_board_items;
DROP FUNCTION IF EXISTS parity_hold_decision_dispatch();
DROP FUNCTION IF EXISTS parity_block_decision_receipt();
DROP FUNCTION IF EXISTS parity_block_decision_card();
DELETE FROM audit_events WHERE metadata::jsonb->>'decisionId' LIKE '78100000-0000-4000-8000-%';
DELETE FROM factory_attention_receipts WHERE source_id LIKE '78100000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-decision-action-%';
DELETE FROM factory_board_items WHERE id::text LIKE '78200000-0000-4000-8000-%';
DELETE FROM factory_work_items WHERE id::text LIKE '78300000-0000-4000-8000-%';
SQL
}
trap cleanup EXIT
start() {
    local mode=$1
    if [[ $mode == original ]]; then
        setsid env PORT="$port" HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev >"$root/$mode.log" 2>&1 &
    else
        setsid env PORT="$port" "$native" >"$root/$mode.log" 2>&1 &
    fi
    pid=$!
    for ((attempt = 0; attempt < 150; attempt++)); do
        if curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then return; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .2
    done
    cat "$root/$mode.log" >&2
    return 1
}
post() {
    local verb=$1 id=$2 output=$3
    curl -sS --max-time 5 -X POST -A decision-action-parity -w '%{http_code}\n' -o "$output.body" \
        "http://127.0.0.1:$port/web/factory/projects/$project/decisions/$id/$verb" >"$output.status"
}
now_stamp() {
    sql -c "SELECT to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')
      FROM factory_deferred_decisions WHERE id = '$1' AND updated_at = date_trunc('milliseconds', updated_at)
        AND updated_at BETWEEN now() - interval '1 minute' AND now()"
}
snapshot() {
    sql -v mode="${1:-normalized}" <<'SQL'
SELECT jsonb_build_object(
 'decisions',(SELECT jsonb_agg(CASE WHEN :'mode' = 'normalized' AND d.status IN ('pending','retry')
     THEN to_jsonb(d)-'updated_at'-'available_at'-'approved_at' ELSE to_jsonb(d) END ORDER BY d.id)
     FROM factory_deferred_decisions d WHERE idempotency_key LIKE 'parity-decision-action-%'),
 'receipts',(SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id)
     FROM factory_attention_receipts r WHERE source_id LIKE '78100000-0000-4000-8000-%'),
 'cards',(SELECT jsonb_agg(CASE WHEN :'mode' = 'normalized' THEN to_jsonb(b)-'autonomy_armed_at'
     ELSE to_jsonb(b) END ORDER BY b.id) FROM factory_board_items b WHERE id::text LIKE '78200000-0000-4000-8000-%'),
 'audit',(SELECT jsonb_agg(CASE WHEN :'mode' = 'normalized' THEN to_jsonb(a)-'id'-'occurred_at'
     ELSE to_jsonb(a) END ORDER BY a.metadata::jsonb->>'decisionId')
     FROM audit_events a WHERE a.metadata::jsonb->>'decisionId' LIKE '78100000-0000-4000-8000-%'));
SQL
}
native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native"
chmod +x "$native"
sql -f <(. "$source_dir/sql/decision-action-fixtures.sh"; decision_action_fixtures_sql)
mkdir "$root/recording"
"$recorder" app record "$root/recording" --name decision-action-refusals --http --no-traps \
    --inputs "$source_dir/decision-action-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$root/recording" --build "$native" --json >"$root/replay.json" || {
    cat "$root/replay.json"; exit 1;
}
jq -e '.total == 11 and .passed == .total and .fallback.names == []' "$root/replay.json"

for mode in original native; do
    sql -f <(. "$source_dir/sql/decision-action-fixtures.sh"; decision_action_fixtures_sql)
    cd "$root"
    start "$mode"
    local_card_before=$(sql -c "SELECT to_jsonb(b) FROM factory_board_items b WHERE id='78200000-0000-4000-8000-000000000001'")
    [[ -n $local_card_before ]]
    post approve 78100000-0000-4000-8000-000000000001 "$mode.approve"
    [[ $(<"$mode.approve.status") == 200 ]]
    stamp=$(now_stamp 78100000-0000-4000-8000-000000000001); [[ -n $stamp ]]
    jq -ce --arg stamp "$stamp" 'select(.decision.id == "78100000-0000-4000-8000-000000000001" and .decision.status == "pending" and .decision.attempts == 0 and
        .decision.updatedAt == $stamp) | .decision.updatedAt = "approval-time"' "$mode.approve.body" >>"$mode.successes"
    sql -c "SELECT 1 FROM factory_deferred_decisions WHERE id='78100000-0000-4000-8000-000000000001' AND status='pending' AND attempts=0 AND approved_by='local' AND approved_at=updated_at AND updated_at=available_at" | grep -qx 1
    [[ $(sql -c "SELECT b.autonomy_armed_at = d.approved_at AND b.changed_at='2099-01-01 00:00:00.001+00'
        FROM factory_board_items b JOIN factory_deferred_decisions d ON d.work_item_id = b.id::text
        WHERE d.id='78100000-0000-4000-8000-000000000001'") == t ]]
    card_after=$(sql -c "SELECT to_jsonb(b) - 'autonomy_armed_at' - 'changed_at' FROM factory_board_items b WHERE id='78200000-0000-4000-8000-000000000001'")
    card_before=$(jq -cS 'del(.autonomy_armed_at,.changed_at)' <<<"$local_card_before")
    [[ $(jq -cS 'del(.autonomy_armed_at,.changed_at)' <<<"$card_after") == "$card_before" ]]
    [[ $(sql -c "SELECT count(*) FROM factory_attention_receipts WHERE source_id='78100000-0000-4000-8000-000000000001'") == 1 ]]
    [[ $(sql -c "SELECT id::text || ':' || occurrence FROM factory_attention_receipts WHERE source_id='78100000-0000-4000-8000-000000000001'") == '78400000-0000-4000-8000-000000000006:1' ]]
    post retry 78100000-0000-4000-8000-000000000002 "$mode.retry"
    [[ $(<"$mode.retry.status") == 200 ]]
    stamp=$(now_stamp 78100000-0000-4000-8000-000000000002); [[ -n $stamp ]]
    jq -ce --arg stamp "$stamp" 'select(.decision.id == "78100000-0000-4000-8000-000000000002" and .decision.status == "retry" and .decision.attempts == 0 and
        .decision.updatedAt == $stamp and .decision.lastError == null and .decision.failureCode == null and .decision.completedAt == null)
        | .decision.updatedAt = "retry-time"' "$mode.retry.body" >>"$mode.successes"
    sql -c "SELECT 1 FROM factory_deferred_decisions WHERE id='78100000-0000-4000-8000-000000000002' AND status='retry' AND attempts=0 AND delivery_generation=8 AND lease_owner IS NULL AND lease_expires_at IS NULL AND last_error IS NULL AND failure_code IS NULL AND completed_at IS NULL AND updated_at=available_at" | grep -qx 1
    [[ $(sql -c "SELECT count(*) FROM factory_attention_receipts WHERE source_id='78100000-0000-4000-8000-000000000002' AND occurrence=3") == 0 ]]
    [[ $(sql -c "SELECT count(*) FROM factory_attention_receipts WHERE source_id='78100000-0000-4000-8000-000000000002' AND occurrence=2") == 1 ]]
    [[ $(sql -c "SELECT count(*) FROM audit_events WHERE action='factory.run.approved' AND actor_id='local' AND metadata::jsonb->>'decisionId'='78100000-0000-4000-8000-000000000001' AND targets::jsonb->0->>'type'='work_item' AND targets::jsonb->0->>'id'='78200000-0000-4000-8000-000000000001'") == 1 ]]
    post retry 78100000-0000-4000-8000-000000000008 "$mode.sibling"
    [[ $(<"$mode.sibling.status") == 200 ]]
    stamp=$(now_stamp 78100000-0000-4000-8000-000000000008); [[ -n $stamp ]]
    jq -ce --arg stamp "$stamp" 'select(.decision.status == "retry" and .decision.updatedAt == $stamp)
        | .decision.updatedAt = "retry-time"' "$mode.sibling.body" >>"$mode.successes"
    sql -c "SELECT 1 FROM factory_deferred_decisions WHERE id='78100000-0000-4000-8000-000000000008'
        AND status='retry' AND delivery_generation=5 AND updated_at=available_at" | grep -qx 1
    post approve 78100000-0000-4000-8000-000000000010 "$mode.unlinked"
    [[ $(<"$mode.unlinked.status") == 200 ]]
    stamp=$(now_stamp 78100000-0000-4000-8000-000000000010); [[ -n $stamp ]]
    jq -ce --arg stamp "$stamp" 'select(.decision.status == "pending" and .decision.workItemId == null and .decision.updatedAt == $stamp)
        | .decision.updatedAt = "approval-time"' "$mode.unlinked.body" >>"$mode.successes"
    sql -c "SELECT 1 FROM factory_deferred_decisions WHERE id='78100000-0000-4000-8000-000000000010'
        AND status='pending' AND approved_at=updated_at AND updated_at=available_at" | grep -qx 1
    [[ $(sql -c "SELECT count(*) FROM audit_events WHERE action='factory.run.approved' AND actor_id='local'
        AND metadata::jsonb->>'decisionId'='78100000-0000-4000-8000-000000000010'
        AND targets::jsonb->0->>'type'='rule_decision' AND targets::jsonb->0->>'id'='78100000-0000-4000-8000-000000000010'") == 1 ]]
    [[ $(sql -c "SELECT count(*) FROM audit_events WHERE metadata::jsonb->>'decisionId' LIKE '78100000-0000-4000-8000-%'") == 2 ]]
    # Inject faults only around the attempted mutation, then prove the entire DB snapshot is unchanged.
    sql <<'SQL'
CREATE FUNCTION parity_block_decision_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'decision action receipt fault'; END $$;
CREATE TRIGGER parity_block_decision_receipt BEFORE DELETE ON factory_attention_receipts
 FOR EACH ROW WHEN (OLD.source_id='78100000-0000-4000-8000-000000000006') EXECUTE FUNCTION parity_block_decision_receipt();
SQL
    before_fault=$(snapshot exact)
    post approve 78100000-0000-4000-8000-000000000006 "$mode.receipt-fault"
    [[ $(<"$mode.receipt-fault.status") == 500 ]]
    [[ $(snapshot exact) == "$before_fault" ]]
    sql -c 'DROP TRIGGER parity_block_decision_receipt ON factory_attention_receipts; DROP FUNCTION parity_block_decision_receipt()'
    sql <<'SQL'
CREATE FUNCTION parity_block_decision_card() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'decision action card fault'; END $$;
CREATE TRIGGER parity_block_decision_card BEFORE UPDATE ON factory_board_items
 FOR EACH ROW WHEN (OLD.id='78200000-0000-4000-8000-000000000004') EXECUTE FUNCTION parity_block_decision_card();
SQL
    before_fault=$(snapshot exact)
    post approve 78100000-0000-4000-8000-000000000006 "$mode.card-fault"
    [[ $(<"$mode.card-fault.status") == 500 ]]
    [[ $(snapshot exact) == "$before_fault" ]]
    sql -c 'DROP TRIGGER parity_block_decision_card ON factory_board_items; DROP FUNCTION parity_block_decision_card()'
    post retry 78100000-0000-4000-8000-000000000004 "$mode.stale"
    [[ $(<"$mode.stale.status") == 409 ]]
    jq -e '. == {"error":"decision_not_retryable"}' "$mode.stale.body" >/dev/null
    snapshot >"$mode.snapshot"
    stop
done
cmp "$root/original.successes" "$root/native.successes"
cmp "$root/original.snapshot" "$root/native.snapshot"
printf 'Decision approve/retry refusal, timestamp, receipt, audit, card-arming and rollback checks matched.\n'
