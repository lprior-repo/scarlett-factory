#!/usr/bin/env bash
# Compare the shipped automation-run route with the native front door in a disposable DB.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 3)); then printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2; exit 2; fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${PGPORT:-54339}/scarlett_rust_parity ]]; then
  printf 'Refusing: exact disposable localhost DATABASE_URL and opt-in required.\n' >&2; exit 2
fi
while IFS=: read -r iface _; do
  [[ $iface != *'|'* ]] || continue
  [[ ${iface//[[:space:]]/} == lo ]] || { printf 'Refusing non-loopback network interface.\n' >&2; exit 2; }
done </proc/net/dev
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1"); recorder=$(realpath -e -- "$2"); candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
  [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { printf 'Refusing lab runtime env file.\n' >&2; exit 2; }
done
root=$(mktemp -d "${TMPDIR:-/tmp}/automation-run-replay.XXXXXX")
printf 'Automation run replay: %s\n' "$root"
mkdir "$root/home"
export HOME="$root/home" MASTRA_TELEMETRY_DISABLED=1
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=automation-ingress-private-oracle
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN
unset FACTORY_API_KEY FACTORY_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
export TZ=UTC PGOPTIONS='-c timezone=UTC'
item=8c000000-0000-4000-8000-000000000001
item2=8c000000-0000-4000-8000-000000000002
item3=8c000000-0000-4000-8000-000000000003
req=8b000000-0000-4000-8000-000000000001
padded_req=8b000000-0000-4000-8000-000000000007
stale=8b000000-0000-4000-8000-000000000002
fault=8b000000-0000-4000-8000-000000000099
port=43891 pid=
url=http://127.0.0.1
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() { if [[ -n $pid ]]; then kill -TERM -- "-$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; kill -KILL -- "-$pid" 2>/dev/null || true; pid=; fi; }
cleanup_sql() { . "$source_dir/sql/automation-run-fixtures.sh"; automation_run_cleanup_sql; }
cleanup() { stop; cleanup_sql | sql; }
seed() { . "$source_dir/sql/automation-run-fixtures.sh"; automation_run_fixtures_sql | sed -e "s/@PROJECT@/$project/g" -e "s/@PROJECT2@/$project2/g"; }
create_project() { jq -cn --arg name "$1" '{name:$name}' | curl -fsS --max-time 8 -H 'Content-Type: application/json' -H 'User-Agent: automation-run-private-parity' --data-binary @- "$url:$port/web/factory/projects" | jq -er '.project.id'; }
trap cleanup EXIT
start() {
  local mode=$1
  if [[ $mode == original ]]; then
    setsid env HOST=127.0.0.1 PORT="$port" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev >"$root/$mode.log" 2>&1 &
  else
    setsid env HOST=127.0.0.1 PORT="$port" SCARLETT_PARITY_NATIVE_ONLY=yes \
      RUST_ANYTHING_FALLBACK_JOURNAL="$root/native.journal" PATH=/nonexistent "$candidate" >"$root/$mode.log" 2>&1 &
  fi
  pid=$!
  for ((i=0;i<150;i++)); do if curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then return; fi; kill -0 "$pid" 2>/dev/null || break; sleep .2; done
  cat "$root/$mode.log" >&2; return 1
}
post() {
  local name=$1 path=$2 body=${3-} payload
  payload=$body
  if [[ ${4-} == malformed ]]; then payload='{'; fi
  curl -sS --max-time 8 -H 'Content-Type: application/json' -H 'User-Agent: automation-run-private-parity' \
    -H 'X-Forwarded-For: 192.0.2.10, 192.0.2.11' --data-binary "$payload" \
    -o "$root/$name.body" -w '%{http_code}' "$url:$port$path" >"$root/$name.status"
}
snapshot() { sql <<'SQL'
WITH ingress AS (
 SELECT * FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%'
), evaluations AS (
 SELECT e.*, i.identity, i.factory_project_id, (e.created_at=i.created_at) AS same_timestamp
 FROM factory_rule_evaluations e JOIN ingress i ON i.id::text=e.ingress_id
), deferred AS (
 SELECT d.*, (d.created_at=e.created_at AND d.available_at=e.created_at AND d.updated_at=e.created_at) AS same_timestamp,
        (e.factory_project_id=d.factory_project_id AND e.identity=d.idempotency_key) AS same_scope
 FROM factory_deferred_decisions d LEFT JOIN evaluations e ON d.evaluation_id=e.id::text
 WHERE d.idempotency_key LIKE 'external-orchestrator:8b000000-0000-4000-8000-%'
)
SELECT jsonb_build_object(
 'ingress',(SELECT jsonb_agg(to_jsonb(i) ORDER BY i.factory_project_id,i.identity) FROM ingress i),
 'evaluations',(SELECT jsonb_agg(to_jsonb(e) ORDER BY e.factory_project_id,e.identity) FROM evaluations e),
 'deferred',(SELECT jsonb_agg(to_jsonb(d) ORDER BY d.factory_project_id,d.idempotency_key) FROM deferred d),
 'audit',(SELECT jsonb_agg(to_jsonb(a) ORDER BY a.factory_project_id,a.action,a.metadata::jsonb->>'requestId')
          FROM audit_events a WHERE a.metadata::jsonb->>'requestId' LIKE '8b000000-0000-4000-8000-%'));
SQL
}
normalize() {
  jq -cS '
    .ingress |= map(del(.id,.created_at)) |
    .evaluations |= map(del(.id,.ingress_id,.created_at)) |
    .deferred |= map(del(.id,.evaluation_id,.available_at,.created_at,.updated_at)) |
    .audit |= map(del(.occurred_at))
  ' "$1"
}
# Warm migrations under the original, then record/replay only safe refusal requests.
start original
cleanup_sql | sql
project=$(create_project 'Automation run parity')
project2=$(create_project 'Automation run second project')
stop
sed "s/a1000000-0000-4000-8000-000000000091/$project/" "$source_dir/automation-run-inputs.jsonl" >"$root/inputs.jsonl"
sql -f <(seed)
mkdir "$root/recording"
PORT="$port" "$recorder" app record "$root/recording" --name automation-run-safe-refusals --http --no-traps \
  --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native"
chmod +x "$native"
"$recorder" app replay "$root/recording" --build "$native" --json >"$root/tool-replay.json" || { cat "$root/tool-replay.json"; exit 1; }
jq -e '.total == 3 and .passed == .total and .fallback.names == []' "$root/tool-replay.json"
stop
for mode in original native; do
  if [[ $mode == original ]]; then sql -f <(seed); else
    # Keep the Work registry seeded by the original, but reset the card revisions and writes.
    sql -c "UPDATE factory_board_items SET revision=2 WHERE id='$item';
      DELETE FROM audit_events WHERE metadata::jsonb->>'requestId' LIKE '8b000000-0000-4000-8000-%';
      DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
      DELETE FROM factory_rule_evaluations WHERE ingress_id IN (SELECT id::text FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%');
      DELETE FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
      DELETE FROM factory_board_items WHERE id='8d000000-0000-4000-8000-000000000006';
      DELETE FROM factory_work_items WHERE id IN ('8d000000-0000-4000-8000-000000000006','8d000000-0000-4000-8000-000000000007');
      DELETE FROM factory_work_item_split_state WHERE id='work_item_split';"
  fi
  start "$mode"
  path="/web/factory/projects/$project/work-items/$item/automation-runs"
  valid=$(jq -cn --arg id "$req" '{requestId:$id,expectedRevision:2,role:"work",skillName:"factory-build",arguments:"--fast"}')
  padded=$(jq -cn --arg id "$padded_req" '{requestId:("\uFEFF"+$id+" "),expectedRevision:2,role:" work ",skillName:"factory-build",arguments:" --fast "}')
  post "$mode.invalid-project" "/web/factory/projects/not-a-uuid/work-items/$item/automation-runs" '' malformed
  [[ $(<"$root/$mode.invalid-project.status") == 404 ]]
  jq -e '.error=="Project not found"' "$root/$mode.invalid-project.body" >/dev/null
  post "$mode.invalid-json" "$path" '' malformed; [[ $(<"$root/$mode.invalid-json.status") == 400 ]]
  jq -e '.error=="Invalid JSON body"' "$root/$mode.invalid-json.body" >/dev/null
  post "$mode.invalid-schema" "$path" "$(jq -cn --arg id "$req" '{requestId:$id,expectedRevision:1,role:"work",skillName:"factory-build",arguments:"--fast",extra:true}')"
  [[ $(<"$root/$mode.invalid-schema.status") == 400 ]]; jq -e '.error=="invalid_automation_run_request"' "$root/$mode.invalid-schema.body" >/dev/null
  post "$mode.invalid-role" "$path" "$(jq -cn --arg id "$req" '{requestId:$id,expectedRevision:1,role:"unavailable",skillName:"factory-build",arguments:"--fast"}')"
  [[ $(<"$root/$mode.invalid-role.status") == 400 ]]
  post "$mode.unseated-board" "/web/factory/projects/$project/work-items/8c000000-0000-4000-8000-000000000004/automation-runs" "$(jq -cn --arg id "$req" '{requestId:$id,expectedRevision:2,role:"work",skillName:"factory-build"}')"
  [[ $(<"$root/$mode.unseated-board.status") == 400 ]]; jq -e '.error=="invalid_automation_run_request"' "$root/$mode.unseated-board.body" >/dev/null
  post "$mode.oracle-seated" "/web/factory/projects/$project/work-items/8c000000-0000-4000-8000-000000000004/automation-runs" "$(jq -cn --arg id 8b000000-0000-4000-8000-000000000003 '{requestId:$id,expectedRevision:2,role:"oracle-role",skillName:"factory-build"}')"
  [[ $(<"$root/$mode.oracle-seated.status") == 202 ]]; jq -e '.status=="committed"' "$root/$mode.oracle-seated.body" >/dev/null
  post "$mode.work-item-missing" "/web/factory/projects/$project/work-items/8c000000-0000-4000-8000-000000000005/automation-runs" "$(jq -cn --arg id 8b000000-0000-4000-8000-000000000005 '{requestId:$id,expectedRevision:2,role:"work",skillName:"factory-build"}')"
  [[ $(<"$root/$mode.work-item-missing.status") == 500 ]]
  post "$mode.legacy-other-project" "/web/factory/projects/$project/work-items/8d000000-0000-4000-8000-000000000007/automation-runs" "$(jq -cn --arg id 8b000000-0000-4000-8000-000000000008 '{requestId:$id,expectedRevision:2,role:"oracle-role",skillName:"factory-build"}')"
  [[ $(<"$root/$mode.legacy-other-project.status") == 404 ]]
  [[ $(sql -c "SELECT count(*) FROM factory_work_items WHERE id='8d000000-0000-4000-8000-000000000007'") == 0 ]]
  [[ $(sql -c "SELECT factory_project_id FROM work_items WHERE id='8d000000-0000-4000-8000-000000000007'") == "$project2" ]]
  post "$mode.legacy-copied" "/web/factory/projects/$project/work-items/8d000000-0000-4000-8000-000000000006/automation-runs" "$(jq -cn --arg id 8b000000-0000-4000-8000-000000000004 '{requestId:$id,expectedRevision:2,role:"oracle-role",skillName:"factory-build"}')"
  [[ $(<"$root/$mode.legacy-copied.status") == 202 ]]; jq -e '.status=="committed"' "$root/$mode.legacy-copied.body" >/dev/null
  post "$mode.padded-role" "$path" "$padded"; [[ $(<"$root/$mode.padded-role.status") == 202 ]]; jq -e --arg id "$padded_req" '.status=="committed" and .requestId==$id' "$root/$mode.padded-role.body" >/dev/null
  post "$mode.accepted" "$path" "$valid"; [[ $(<"$root/$mode.accepted.status") == 202 ]]
  jq -e --arg id "$req" '.status=="committed" and .requestId==$id' "$root/$mode.accepted.body" >/dev/null
  scoped_path="/web/factory/projects/$project2/work-items/$item3/automation-runs"
  post "$mode.project-scoped" "$scoped_path" "$valid"; [[ $(<"$root/$mode.project-scoped.status") == 202 ]]
  jq -e --arg id "$req" '.status=="committed" and .requestId==$id' "$root/$mode.project-scoped.body" >/dev/null
  sql -c "UPDATE factory_board_items SET revision=revision+1 WHERE id='$item'"
  post "$mode.repeat" "$path" "$valid"; [[ $(<"$root/$mode.repeat.status") == 200 ]]
  jq -e --arg id "$req" '.status=="replayed" and .requestId==$id' "$root/$mode.repeat.body" >/dev/null
  post "$mode.conflict-item" "/web/factory/projects/$project/work-items/$item2/automation-runs" "$valid"; [[ $(<"$root/$mode.conflict-item.status") == 409 ]]; jq -e '.code=="request_id_conflict"' "$root/$mode.conflict-item.body" >/dev/null
  for what in role skill arguments; do case $what in role) body=$(jq -cn --arg id "$req" '{requestId:$id,expectedRevision:1,role:"plan",skillName:"factory-build",arguments:"--fast"}');; skill) body=$(jq -cn --arg id "$req" '{requestId:$id,expectedRevision:1,role:"work",skillName:"factory-review",arguments:"--fast"}');; arguments) body=$(jq -cn --arg id "$req" '{requestId:$id,expectedRevision:1,role:"work",skillName:"factory-build",arguments:"--other"}');; esac; post "$mode.conflict-$what" "$path" "$body"; [[ $(<"$root/$mode.conflict-$what.status") == 409 ]]; jq -e '.code=="request_id_conflict"' "$root/$mode.conflict-$what.body" >/dev/null; done
  post "$mode.stale" "$path" "$(jq -cn --arg id "$stale" '{requestId:$id,expectedRevision:999,role:"work",skillName:"factory-build",arguments:"--stale"}')"
  [[ $(<"$root/$mode.stale.status") == 409 ]]; jq -e --arg id "$stale" '.status=="rejected" and .code=="stale" and .requestId==$id' "$root/$mode.stale.body" >/dev/null
  [[ $(sql -c "SELECT count(*) FROM factory_rule_ingress WHERE identity='external-orchestrator:$req'") == 2 ]]
  [[ $(sql -c "SELECT count(*) FROM factory_rule_evaluations e JOIN factory_rule_ingress i ON e.ingress_id=i.id::text WHERE i.identity='external-orchestrator:$req' AND e.created_at=i.created_at") == 2 ]]
  [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions d
    JOIN factory_rule_evaluations e ON d.evaluation_id=e.id::text
    JOIN factory_rule_ingress i ON e.ingress_id=i.id::text
    WHERE i.identity='external-orchestrator:$req' AND d.status='pending'
      AND d.work_item_id=i.result->>'itemId' AND d.factory_project_id=i.factory_project_id
      AND d.created_at=i.created_at AND d.available_at=i.created_at AND d.updated_at=i.created_at") == 2 ]]
  [[ $(sql -c "SELECT count(*) FROM audit_events WHERE action='factory.run.queued' AND metadata::jsonb->>'requestId'='$req'") == 2 ]]
  [[ $(sql -c "SELECT count(*) FROM audit_events WHERE action='factory.run.rejected' AND metadata::jsonb->>'requestId'='$stale'") == 1 ]]
  [[ $(sql -c "SELECT count(*) FROM audit_events WHERE metadata::jsonb->>'requestId' IN ('$req','$stale')
    AND actor_type='system' AND actor_id='factory-external-orchestrator'
    AND context::jsonb->>'userAgent'='automation-run-private-parity'
    AND context::jsonb->>'location'='192.0.2.10' AND targets::jsonb->0->>'type'='work_item'") == 4 ]]
  snapshot >"$root/$mode.snapshot.json"
  [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions WHERE idempotency_key='external-orchestrator:$req' AND status='pending'") == 2 ]]
  [[ $(sql -c "WITH attempted AS (UPDATE factory_deferred_decisions SET status='leased',lease_owner='parity' WHERE idempotency_key='external-orchestrator:$req' RETURNING 1) SELECT count(*) FROM attempted") == 0 ]]
  [[ $(sql -c "SELECT count(*) FROM factory_rule_ingress WHERE identity='external-orchestrator:$stale'") == 0 ]]
  sql <<'SQL'
CREATE FUNCTION parity_abort_automation_enqueue() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'private late automation enqueue fault'; END $$;
CREATE TRIGGER parity_abort_automation_enqueue BEFORE INSERT ON factory_deferred_decisions
 FOR EACH ROW WHEN (NEW.idempotency_key='external-orchestrator:8b000000-0000-4000-8000-000000000099')
 EXECUTE FUNCTION parity_abort_automation_enqueue();
SQL
  post "$mode.rollback" "$path" "$(jq -cn --arg id "$fault" '{requestId:$id,expectedRevision:3,role:"work",skillName:"factory-build"}')"
  [[ $(<"$root/$mode.rollback.status") == 500 ]]
  snapshot >"$root/$mode.after-fault.json"
  cmp "$root/$mode.snapshot.json" "$root/$mode.after-fault.json"
  sql -c 'DROP TRIGGER parity_abort_automation_enqueue ON factory_deferred_decisions; DROP FUNCTION parity_abort_automation_enqueue()'
  stop
done
[[ ! -s $root/native.journal ]]
for case in invalid-project invalid-json invalid-schema invalid-role unseated-board oracle-seated work-item-missing legacy-other-project legacy-copied accepted project-scoped repeat conflict-item conflict-role conflict-skill conflict-arguments stale; do
  cmp "$root/original.$case.status" "$root/native.$case.status"
  cmp "$root/original.$case.body" "$root/native.$case.body"
done
normalize "$root/original.snapshot.json" >"$root/original.normalized.json"
normalize "$root/native.snapshot.json" >"$root/native.normalized.json"
cmp "$root/original.normalized.json" "$root/native.normalized.json"
printf 'HTTP/order and persisted snapshots matched. Evidence: %s\n' "$root"
