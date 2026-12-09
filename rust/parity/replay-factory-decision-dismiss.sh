#!/usr/bin/env bash
# Run only with a warmed, disposable Factory database and unshared loopback.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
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
root=$(mktemp -d "${TMPDIR:-/tmp}/decision-dismiss-replay.XXXXXX")
printf 'Decision dismissal replay: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'

project=a1000000-0000-4000-8000-000000000001
card=72000000-0000-4000-8000-000000000001
port=43717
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
BEGIN;
DROP TRIGGER IF EXISTS parity_block_dismissal ON factory_attention_receipts;
DROP FUNCTION IF EXISTS parity_block_dismissal();
DELETE FROM audit_events WHERE metadata::jsonb->>'decisionId' LIKE '78000000-0000-4000-8000-%';
DELETE FROM factory_attention_receipts WHERE source_id LIKE '78000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-dismiss-%';
COMMIT;
SQL
}
trap cleanup EXIT
start() {
    local mode=$1
    if [[ $mode == original ]]; then
        setsid env PORT="$port" HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev > "$root/$mode.log" 2>&1 &
    else
        setsid env PORT="$port" "$native" > "$root/$mode.log" 2>&1 &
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

native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
sql -f <(. "$source_dir/sql/decision-dismiss-fixtures.sh"; decision_dismiss_fixtures_sql)
mkdir "$root/recording"
"$recorder" app record "$root/recording" --name decision-dismiss-refusals --http --no-traps \
    --inputs "$source_dir/decision-dismiss-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/replay.json" || {
    cat "$root/replay.json"
    exit 1
}
jq -e '.total == 6 and .passed == .total and .fallback.names == []' "$root/replay.json"

decision_id() { printf '78000000-0000-4000-8000-%012d' "$1"; }
dismiss() {
    local decision=$1 output=$2
    curl -sS --max-time 5 -X POST -A decision-dismiss-parity \
        -H 'X-Forwarded-For: 127.0.0.1, 127.0.0.2' -w '%{http_code}\n' -o "$output.body" \
        "http://127.0.0.1:$port/web/factory/projects/$project/decisions/$decision/dismiss" > "$output.status"
}
body_for() {
    local decision=$1 output=$2 stamp
    stamp=$(sql -c "SELECT to_char(completed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')
        FROM factory_deferred_decisions WHERE id = '$decision' AND status = 'dismissed'
          AND completed_at = updated_at AND completed_at = date_trunc('milliseconds', completed_at)
          AND completed_at BETWEEN now() - interval '1 minute' AND now()")
    [[ -n $stamp ]]
    jq -cSe --arg id "$decision" --arg stamp "$stamp" '
        select(.decision.id == $id and .decision.status == "dismissed" and (.decision.canRetry | not)
            and .decision.completedAt == $stamp and .decision.updatedAt == $stamp)
        | .decision.completedAt = "dismissal-time" | .decision.updatedAt = "dismissal-time"' "$output.body"
}
snapshot() {
    sql <<'SQL'
SELECT jsonb_build_object(
    'decisions', (SELECT jsonb_agg(CASE WHEN d.status = 'dismissed' THEN
        to_jsonb(d) - 'updated_at' - 'completed_at' ELSE to_jsonb(d) END ORDER BY d.id)
        FROM factory_deferred_decisions d WHERE idempotency_key LIKE 'parity-dismiss-%'),
    'receipts', (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id)
        FROM factory_attention_receipts r WHERE source_id LIKE '78000000-0000-4000-8000-%'),
    'audit', (SELECT jsonb_agg(to_jsonb(a) - 'occurred_at' - 'id' ORDER BY a.metadata::jsonb->>'decisionId')
        FROM audit_events a WHERE a.metadata::jsonb->>'decisionId' LIKE '78000000-0000-4000-8000-%')
);
SQL
}

for mode in original native; do
    sql -f <(. "$source_dir/sql/decision-dismiss-fixtures.sh"; decision_dismiss_fixtures_sql)
    cd "$root"
    start "$mode"
    before_card=$(sql -c "SELECT to_jsonb(b) FROM factory_board_items b WHERE id = '$card'")
    [[ -n $before_card ]]
    for index in 1 2; do
        id=$(decision_id "$index")
        dismiss "$id" "$mode.$index"
        [[ $(<"$mode.$index.status") == 200 ]]
        body_for "$id" "$mode.$index" >> "$mode.successes"
        dismiss "$id" "$mode.repeat-$index"
        [[ $(<"$mode.repeat-$index.status") == 409 ]]
        jq -e '. == {"error":"decision_not_proposed"}' "$mode.repeat-$index.body" > /dev/null
    done
    id=$(decision_id 3)
    dismiss "$id" "$mode.race-1" & first=$!
    dismiss "$id" "$mode.race-2" & second=$!
    wait "$first" "$second"
    [[ $(sort "$mode.race-1.status" "$mode.race-2.status") == $'200\n409' ]]
    for number in 1 2; do
        if [[ $(<"$mode.race-$number.status") == 200 ]]; then
            body_for "$id" "$mode.race-$number" >> "$mode.successes"
        fi
    done
    [[ $(sql -c "SELECT to_jsonb(b) FROM factory_board_items b WHERE id = '$card'") == "$before_card" ]]
    snapshot > "$mode.snapshot"
    jq -e '(.receipts | map(.id[-1:])) == ["3","4","5","6","9"] and
        (.audit | length) == 3 and all(.audit[]; .action == "factory.run.dismissed" and .actor_id == "local") and
        (.audit[0].targets[0].type == "work_item") and (.audit[1].targets[0].type == "rule_decision")' "$mode.snapshot" > /dev/null

    sql <<'SQL'
CREATE FUNCTION parity_block_dismissal() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'refuse decision receipt deletion for atomicity replay'; END $$;
CREATE TRIGGER parity_block_dismissal BEFORE DELETE ON factory_attention_receipts
  FOR EACH ROW WHEN (OLD.source_id = '78000000-0000-4000-8000-000000000006')
  EXECUTE FUNCTION parity_block_dismissal();
SQL
    dismiss "$(decision_id 6)" "$mode.refused"
    [[ $(<"$mode.refused.status") == 500 ]]
    snapshot > "$mode.rollback"
    cmp "$mode.snapshot" "$mode.rollback"
    sql -c 'DROP TRIGGER parity_block_dismissal ON factory_attention_receipts; DROP FUNCTION parity_block_dismissal()'
    stop
done
cmp "$root/original.successes" "$root/native.successes"
cmp "$root/original.snapshot" "$root/native.snapshot"
printf 'Matched linked/unlinked dismissals, one-winner races, and receipt deletion rollback.\n'
