#!/usr/bin/env bash
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
source "$repo/rust/parity/slice-turn-lab.sh"
slice_lab_init dispatch-turn 4536 55446 live
slice_lab_setup_sandbox
slice_lab_start_db
if [[ -n ${SCARLETT_TURN_PROVIDER_URL:-} ]]; then
  [[ $SCARLETT_TURN_PROVIDER_URL =~ ^http://127\.0\.0\.1:[0-9]+/v1$ ]] || exit 2
  : "${SCARLETT_TURN_MODEL:?Set the model served on loopback}"
  slice_lab_native_env
  native_env+=("SCARLETT_TURN_PROVIDER_URL=$SCARLETT_TURN_PROVIDER_URL" "SCARLETT_TURN_MODEL=$SCARLETT_TURN_MODEL" "SCARLETT_TURN_PROVIDER_KEY=local"
    "SCARLETT_TURN_INSTRUCTIONS=Call run_cargo_test exactly once with package approved_tool_fixture. Then report its result in one sentence.")
else
  slice_lab_start_loopback slice-03-fixtures
  slice_lab_native_env
fi
slice_lab_start_app
base="http://127.0.0.1:$port"
sql() { psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "$1"; }
post() { curl -fsS --max-time 15 --json "$2" "$base$1"; }
await_sql() {
  for ((i=0; i<${3:-150}; i++)); do
    if [[ $(sql "$1") == "$2" ]]; then return; fi
    sleep .2
  done
  sql "SELECT status, last_error FROM factory_deferred_decisions"
  sql "SELECT status, attempts FROM factory_pending_starts"
  tail -10 "$lab/app.log" >&2
  return 1
}
project=$(post /web/factory/projects '{"name":"Dispatch fixture"}' | jq -er '.project.id')
path="/web/factory/projects/$project"
card=$(post "$path/work-items" '{"title":"Test the fixture","board":"work","stages":["intake"]}' | jq -er '.workItem')
item=$(jq -er '.id' <<<"$card")
request=$(jq -c '{requestId:"8b000000-0000-4000-8000-000000000012",expectedRevision:.revision,role:"work",skillName:"factory-build",arguments:"Call run_cargo_test once with package approved_tool_fixture. Report the result."}' <<<"$card")
automation="$path/work-items/$item/automation-runs"
post "$automation" "$request" >"$lab/accepted.json"
await_sql "SELECT status FROM factory_deferred_decisions WHERE work_item_id='$item'" proposed
[[ $(sql "SELECT count(*) FROM factory_pending_starts") == 0 ]]
decision=$(sql "SELECT id FROM factory_deferred_decisions WHERE work_item_id='$item'")
curl -fsS -X POST "$base$path/decisions/$decision/approve" >"$lab/approval.json"
await_sql "SELECT count(*) FROM factory_run_bindings WHERE work_item_id='$item' AND status='active'" 1
session=$(sql "SELECT session_id FROM factory_run_bindings WHERE work_item_id='$item' AND status='active'")
controller="/api/agent-controller/code/sessions/$session"
listen() {
  curl -fsSN --max-time 180 "$base$controller/stream" >"$lab/events" &
  stream=$!
  for ((i=0; i<$1; i++)); do
    call=$(sed -n 's/^data: *//p' "$lab/events" | jq -Rr 'fromjson? | select(.type=="tool_approval_required" and .toolName=="run_cargo_test" and .args=={package:"approved_tool_fixture"}) | .toolCallId')
    if [[ -n $call ]]; then return; fi
    kill -0 "$stream" 2>/dev/null || break
    sleep .2
  done
  tail "$lab/app.log" >&2
  return 1
}
disconnect() {
  kill "$stream" 2>/dev/null || true
  wait "$stream" 2>/dev/null || true
}
listen 600
first_call=$call
disconnect
listen 25
[[ $call == "$first_call" ]]
[[ $(sql "SELECT count(*) FROM factory_open_runs WHERE ended_at IS NULL AND session_id='$session'") == 1 ]]
[[ $(sql "SELECT count(*) FROM factory_deferred_decisions WHERE status='succeeded'") == 0 ]]
post "$controller/tool-approval" "$(jq -cn --arg id "$call" '{toolCallId:$id,approved:true}')" >"$lab/tool.json"
await_sql "SELECT status FROM factory_pending_starts" sent 600
await_sql "SELECT status FROM factory_deferred_decisions" succeeded
[[ $(sql "SELECT end_reason FROM factory_open_runs WHERE closed_at IS NOT NULL") == complete ]]
disconnect
sed -n 's/^data: *//p' "$lab/events" | jq -Res --arg id "$call" 'split("\n") | map(fromjson?) | any(.[]; .type=="tool_end" and .toolCallId==$id and .result.exit_code==0 and .result.status=="succeeded") and any(.[]; .type=="agent_end")' >/dev/null
[[ $(sql "SELECT count(*) FROM mastra_messages WHERE thread_id='$session' AND content::text LIKE '%test result: ok%'") -ge 1 ]]
messages="$base$controller/threads/$session/messages"
curl -fsS "$messages" >"$lab/before.json"
jq -e '
  ([.messages[] | select(.role=="signal") | .content.parts[] |
    select(.type=="text" and (.text | contains("# Factory Build")) and (.text | contains("ARGUMENTS:")))] | length)==1 and
  any(.messages[] | select(.role=="assistant") | .content.parts[]; .type=="text" and (.text | length)>0)
' "$lab/before.json" >/dev/null
slice_lab_stop_app
native_env+=("SCARLETT_TURN_PROVIDER_URL=$base/unavailable-provider")
slice_lab_start_app
curl -fsS "$messages" >"$lab/after.json"
diff -u <(jq -S . "$lab/before.json") <(jq -S . "$lab/after.json")
post "$automation" "$request" >"$lab/repeated.json"
[[ $(sql 'SELECT count(*) FROM factory_pending_starts') == 1 ]]
[[ $(sql 'SELECT count(*) FROM factory_deferred_decisions') == 1 ]]
sql "INSERT INTO factory_deferred_decisions
  (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
   actor, decision, status, attempts, available_at, created_at, updated_at)
  SELECT gen_random_uuid(),org_id,factory_project_id,evaluation_id,work_item_id,'failed-follow-up',causal_chain,
    actor,jsonb_build_object('type','sendMessage','role','work','message','Follow up.'),'pending',0,now(),now(),now()
  FROM factory_deferred_decisions WHERE id='$decision'"
await_sql "SELECT status || ':' || failure_code FROM factory_deferred_decisions WHERE idempotency_key='failed-follow-up'" failed:run_failed
[[ $(sql "SELECT attempts FROM factory_pending_starts WHERE status='failed'") == 5 ]]
[[ $(sql "SELECT count(*) FROM factory_open_runs WHERE end_reason='error' AND closed_at IS NOT NULL") == 5 ]]
sql "UPDATE factory_pending_starts SET kickoff_key='unrelated' WHERE status='sent'"
code=$(curl -sS --max-time 4 -o "$lab/unowned.json" -w '%{http_code}' "$base$controller/stream")
[[ $code == 500 ]]
jq -e '.error=="Factory session ownership is unavailable."' "$lab/unowned.json" >/dev/null
printf 'Passed dispatch, approval, tool, durable reply, restart, duplicate intake, provider failure and ownership checks. lab=%s\n' "$lab"
