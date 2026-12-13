#!/usr/bin/env bash
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/decision-replay-lab.sh"
cleanup() {
    if [[ $? != 0 && -s ${body:-} ]]; then
        printf '%s %s returned %s\n' "$mode" "$name" "${status:-no status}" >&2
        cat "$body" >&2
    fi
    stop
    sql -c "DROP TRIGGER IF EXISTS parity_hold_stored_claim ON factory_deferred_decisions;
            DROP FUNCTION IF EXISTS parity_hold_stored_claim();
            DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-stored-board-decisions-%'"
}
trap cleanup EXIT
sql <<'SQL'
CREATE FUNCTION parity_hold_stored_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'stored board fixture blocks dispatch'; END $$;
CREATE TRIGGER parity_hold_stored_claim BEFORE UPDATE ON factory_deferred_decisions
    FOR EACH ROW WHEN (OLD.idempotency_key LIKE 'parity-stored-board-decisions-%'
        AND (NEW.status='leased' OR (OLD.status='retry' AND NEW.status='proposed')))
    EXECUTE FUNCTION parity_hold_stored_claim();
SQL
jq -r '[.name,.method,.path] | @tsv' "$source_dir/factory-stored-board-decisions-inputs.jsonl" > "$root/requests"
[[ $(wc -l < "$root/requests") == 5 ]]
for mode in original native; do
    sql -c "DELETE FROM factory_board_definition_versions WHERE factory_project_id = 'b2000000-0000-4000-8000-000000000001'"
    sql -f "$source_dir/factory-stored-board-decisions-fixtures.sql"
    start "$mode"
    while IFS=$'\t' read -r name method path; do
        body="$root/$mode.$name"
        status=$(curl -sS --max-time 10 -X "$method" -H 'Accept: application/json' \
            -o "$body" -w '%{http_code}' "http://127.0.0.1:$port$path")
        case "$name" in
            stored-board-decisions-*)
                [[ $status == 200 ]]
                jq -ceS 'select([.decisions[] | [.role,.canRetry]] == [["qa",true],["qa",false]])' "$body" ;;
            *-requeued)
                [[ $status == 200 ]]
                stamp=$(now_stamp b2300000-0000-4000-8000-000000000002)
                [[ -n $stamp ]]
                jq -ceS --arg stamp "$stamp" 'select(.decision.updatedAt == $stamp and .decision.status == "retry")
                    | .decision.updatedAt = "retry-time"' "$body" ;;
            *)
                [[ $status == 409 ]]
                jq -ceS 'select(. == {"error":"decision_not_retryable"})' "$body" ;;
        esac
    done < "$root/requests" > "$root/$mode.responses"
    stop
done
cmp "$root/original.responses" "$root/native.responses"
