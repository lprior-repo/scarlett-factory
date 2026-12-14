#!/usr/bin/env bash
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd -P)
source "$here/lib/hold-run.sh"
[[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} == yes &&
   ${DATABASE_URL:-} == postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:-54339}/scarlett_rust_parity ]] || exit 2
root=$(mktemp -d "$1/model-turn.XXXXXX")
fixture=$here/../app/tests/fixtures/session-model-turn.json
custom_fixture=$here/../app/tests/fixtures/session-custom-provider-turn.json
provider=http://127.0.0.1:4131
base=http://127.0.0.1:4127
wire=$root/wire.jsonl
trap hold_cleanup EXIT
jq '[ "deep","changed","deleted","explicit","default","isolated" ] | map({
  kind:"text",text:("reply-"+.),expectHeaders:{authorization:("Bearer "+(if .=="isolated" then "runtime" else "synthetic-oracle-only" end))}
}) + [{kind:"text",text:"reply-anthropic",expectHeaders:{"x-api-key":"personal-anthropic"}},{kind:"text",text:"reply-gateway",expectHeaders:{authorization:"Bearer synthetic-gateway"}},{kind:"text",text:"reply-custom-org turn-org-key turn-org-header",expectHeaders:{"x-api-key":"turn-org-key","x-turn-trace":"turn-org-header"}},{kind:"text",text:"reply-custom-user turn-user-key turn-user-header",expectHeaders:{authorization:"Bearer turn-user-key","x-turn-trace":"turn-user-header"}},{kind:"stream_error",chunks:["reply-custom-error turn-user-","key turn-user-hea","der"],error:{error:{message:"provider echoed turn-user-key turn-user-header",code:"synthetic_error"}},expectHeaders:{authorization:"Bearer turn-user-key","x-turn-trace":"turn-user-header"}}]' -n > "$root/script.json"
setsid env -i HOME="$root" FAKE_PROVIDER_PORT=4131 FAKE_PROVIDER_LOG="$wire" \
  FAKE_PROVIDER_SCRIPT="$root/script.json" "$("$here/build-fake-provider.sh")" >"$root/fake.log" 2>&1 &
hold_track "$!"
setsid env -i PATH=/nonexistent MASTRACODE_UI_DIST="${MASTRACODE_UI_DIST:-}" HOME="$root" TMPDIR="$root" DATABASE_URL="$DATABASE_URL" \
  SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_DISPOSABLE_DB=yes PORT=4127 \
  FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  FACTORY_STATE_SECRET=oracle-local-only MASTRA_GATEWAY_URL="$provider" MASTRA_AUTO_REFRESH_PROVIDERS=false OPENAI_BASE_URL="$provider/v1" ANTHROPIC_BASE_URL="$provider/v1" \
  SCARLETT_TURN_PROVIDER_URL="$provider/v1" SCARLETT_TURN_PROVIDER_KEY=runtime \
  SCARLETT_TURN_MODEL=oracle-model "$2" >"$root/native.log" 2>&1 &
native_pid=$!
hold_track "$native_pid"
for url in "$provider" "$base"; do
  curl -fs --retry-connrefused --retry 45 --retry-delay 1 --max-time 5 "$url/health" >/dev/null || { cat "$root/native.log" "$root/fake.log" >&2; exit 1; }
done
request() {
  local code=$1 filter=$2 actual
  local -a fields
  mapfile -t fields < <(jq -cr ".requests | ($filter) | .method,.path,.body" "$fixture")
  actual=$(curl -sS --max-time 15 -X "${fields[0]}" -H "Origin: $base" -H 'Content-Type: application/json' \
    --data "${fields[2]}" -o "$root/result" -w '%{http_code}' "$base${fields[1]}")
  [[ $actual == "$code" ]] || { echo "$filter returned $actual, expected $code" >&2; cat "$root/result" >&2; exit 1; }
}
custom_request() {
  local code=$1 filter=$2 actual
  local -a fields
  mapfile -t fields < <(jq -cr ".requests | ($filter) | .method,.path,.body" "$custom_fixture")
  actual=$(curl -sS --max-time 15 -X "${fields[0]}" -H "Origin: $base" -H 'Content-Type: application/json' \
    --data "${fields[2]}" -o "$root/result" -w '%{http_code}' "$base${fields[1]}")
  [[ $actual == "$code" ]] || { echo "$filter returned $actual, expected $code" >&2; cat "$root/result" >&2; exit 1; }
}
custom_select() {
  local provider=$1 path body actual
  path=$(jq -r '.requests.select_model.path' "$custom_fixture")
  body=$(jq -c --arg project "$custom_project" --arg provider "$provider" \
    '.requests.select_model.body | .resourceId=$project | .selection.modelId=($provider+"/alpha")' "$custom_fixture")
  actual=$(curl -sS --max-time 15 -X PUT -H "Origin: $base" -H 'Content-Type: application/json' \
    --data "$body" -o "$root/result" -w '%{http_code}' "$base$path")
  [[ $actual == 200 ]] || { echo "model selection returned $actual" >&2; cat "$root/result" >&2; exit 1; }
}
custom_create_session() {
  local body actual
  body=$(jq -c --arg project "$custom_project" \
    '.requests.seed_thread | {resourceId:$project,sessionId:.sessionId,threadId:.threadId}' "$custom_fixture")
  actual=$(curl -sS --max-time 15 -X POST -H "Origin: $base" -H 'Content-Type: application/json' \
    --data "$body" -o "$root/create-session.json" -w '%{http_code}' "$base/api/agent-controller/code/sessions")
  [[ $actual == 200 ]] || { echo "custom session create returned $actual" >&2; cat "$root/create-session.json" >&2; exit 1; }
  jq -e --arg project "$custom_project" --arg session "$session" --arg thread "$thread" \
    '.resourceId==$project and .sessionId==$session and .threadId==$thread' "$root/create-session.json" >/dev/null
}
custom_message_request() {
  local code=$1 path body actual
  path=$(jq -r '.requests.message.path' "$custom_fixture")
  body=$(jq -c '.requests.message.body' "$custom_fixture")
  actual=$(curl -sS --max-time 15 -X POST -H "Origin: $base" -H 'Content-Type: application/json' \
    --data "$body" -o "$root/result" -w '%{http_code}' "$base$path")
  [[ $actual == "$code" ]] || { echo "custom message returned $actual, expected $code" >&2; cat "$root/result" >&2; exit 1; }
}
custom_history() {
  local path actual
  path="/api/agent-controller/code/sessions/$session/threads/$thread/messages?perPage=false"
  actual=$(curl -sS --max-time 15 -H "Origin: $base" -o "$root/history.json" -w '%{http_code}' "$base$path")
  [[ $actual == 200 ]] || { echo "custom thread history returned $actual, expected 200" >&2; cat "$root/history.json" >&2; exit 1; }
  [[ $(cat "$root/history.json") != *"turn-user-key"* ]]
  [[ $(cat "$root/history.json") != *"turn-user-header"* ]]
}
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -c "$1"; }
state() { pg "SELECT metadata FROM mastra_threads WHERE id='model-selection-thread'"; }
turn() {
  local label=$1 model=$2 thread=${3:-model-selection-thread} path=/v1/responses resource=local
  local reply_match="content::jsonb->'parts' @> '[{\"type\":\"text\",\"text\":\"reply-$label\"}]'"
  if [[ $label == custom-* ]]; then
    reply_match="content::jsonb->'parts'->0->>'text' LIKE 'reply-$label %'"
  fi
  if [[ $label == gateway ]]; then path=/v1/chat/completions; fi
  if [[ $label == anthropic ]]; then path=/v1/messages; fi
  if [[ $label == custom-* ]]; then path=/v1/chat/completions; fi
  if [[ $label == isolated ]]; then
    path=/v1/chat/completions
    request 200 '.message | .path |= sub("model-selection-session";"isolated")'
  elif [[ $label == custom-* ]]; then
    resource=$custom_project
    curl -sSN --max-time 3 -H "Origin: $base" \
      "$base/api/agent-controller/code/sessions/$session/stream?displayState=false" \
      -o "$root/events-$label" 2>/dev/null &
    local stream_pid=$!
    sleep .1
    custom_message_request 200
    wait "$stream_pid" || [[ $? == 28 ]]
  else
    request 200 '.message'
  fi
  for _ in {1..100}; do
    if [[ $(pg "SELECT count(*) FROM mastra_messages WHERE thread_id='$thread' AND \"resourceId\"='$resource'
      AND role='assistant' AND $reply_match") == 1 ]]; then
      jq -es --arg model "$model" --arg path "$path" --arg label "$label" '
        map(select(.body.stream == true)) | last |
        .path==$path and .body.model==$model and .response.status==200 and
        (.response.body | contains("reply-"+$label)) and
        (if $path=="/v1/responses" then (.response.body|contains("response.completed")) elif $path=="/v1/messages" then (.response.body|contains("message_stop")) else true end)
      ' "$wire" >/dev/null
      if [[ $label == custom-org ]]; then
        [[ $(pg "SELECT content::text FROM mastra_messages WHERE thread_id='$thread' AND \"resourceId\"='$resource' AND role='assistant' ORDER BY \"createdAt\" DESC LIMIT 1") == *"[redacted]"* ]]
        [[ $(pg "SELECT content::text FROM mastra_messages WHERE thread_id='$thread' AND \"resourceId\"='$resource' AND role='assistant'") != *"turn-org-key"* ]]
        [[ $(pg "SELECT content::text FROM mastra_messages WHERE thread_id='$thread' AND \"resourceId\"='$resource' AND role='assistant'") != *"turn-org-header"* ]]
        [[ $(jq -sr 'last.response.body' "$wire") == *"turn-org-key"* ]]
        [[ $(jq -sr 'last.response.body' "$wire") == *"turn-org-header"* ]]
        [[ $(cat "$root/events-$label") == *"reply-custom-org [redacted]"* ]]
        [[ $(cat "$root/events-$label") == *'delta":"[redacted]"'* ]]
        [[ $(cat "$root/events-$label") != *"turn-org-key"* ]]
        [[ $(cat "$root/events-$label") != *"turn-org-header"* ]]
      elif [[ $label == custom-user ]]; then
        [[ $(pg "SELECT content::text FROM mastra_messages WHERE thread_id='$thread' AND \"resourceId\"='$resource' AND role='assistant' ORDER BY \"createdAt\" DESC LIMIT 1") == *"[redacted]"* ]]
        [[ $(pg "SELECT content::text FROM mastra_messages WHERE thread_id='$thread' AND \"resourceId\"='$resource' AND role='assistant'") != *"turn-user-key"* ]]
        [[ $(pg "SELECT content::text FROM mastra_messages WHERE thread_id='$thread' AND \"resourceId\"='$resource' AND role='assistant'") != *"turn-user-header"* ]]
        [[ $(jq -sr 'last.response.body' "$wire") == *"turn-user-key"* ]]
        [[ $(jq -sr 'last.response.body' "$wire") == *"turn-user-header"* ]]
        [[ $(cat "$root/events-$label") == *"reply-custom-user [redacted]"* ]]
        [[ $(cat "$root/events-$label") == *'delta":"[redacted]"'* ]]
        [[ $(cat "$root/events-$label") != *"turn-user-key"* ]]
        [[ $(cat "$root/events-$label") != *"turn-user-header"* ]]
      fi
      echo "PASS $label $model"
      return
    fi
    sleep .1
  done
  jq -c '[.path,.body.model,.response.status]' "$wire" >&2
  echo "Missing persisted reply for $label in $thread" >&2
  exit 1
}
request 200 '.seed_openai | .body={key:"organization-only",scope:"org"}'
for name in seed_openai save_packs create_session named_pack; do request 200 ".$name"; done
before=$(state)
request 409 '.named_pack | .body.threadId="stale-thread"'
request 404 '.named_pack | .body.selection.packId="absent"'
request 403 '.named_pack | .body.resourceId="unrelated"'
[[ $(state) == "$before" ]]
turn deep "$(jq -r .user.model "$fixture")"
jq -es --slurpfile ref "$fixture" '
  $ref[0] as $r | map(select(.body.stream==true)) |
  length==1 and (first | (.body.input|tostring|contains($r.requests.message.body.message)) and
    {path,model:.body.model,reasoning:.body.reasoning,stream:.body.stream,status:.response.status,
     completed:(.response.body|contains("response.completed"))}==$r.user)
' "$wire" >/dev/null
request 200 '.seed_openai | .path |= sub("openai";"mastra") | .body.key="synthetic-gateway"'
if [[ -n ${SCARLETT_BROWSER_PARITY:-} ]]; then
  project=$(curl -fsS --json '{"name":"Model selector"}' "$base/web/factory/projects" | jq -er .project.id)
  jq -c --arg project "$project" '.requests.create_session.body + {
    projectId:$project,workspaceId:.requests.create_session.body.sessionId,explicitModelId:"mastra/openai/gpt-4o"
  }' "$fixture" | "$SCARLETT_BROWSER_PARITY" 4127 --session-selector-fixture
fi
request 200 '.save_packs | .body.modelPacks[1].models[0].modelId="openai/gpt-5.1"'
turn changed gpt-5.1
request 200 '.save_packs | del(.body.modelPacks[1])'
turn deleted gpt-4o
request 200 '.named_pack | .body.selection={kind:"model",modelId:"openai/gpt-5-mini",thinkingLevel:"low"}'
turn explicit gpt-5-mini
request 200 '.named_pack | .body.selection={kind:"default"}'
turn default gpt-4o
before=$(state)
request 200 '.create_session | .body.sessionId="isolated" | .body.threadId="isolated-thread"'
turn isolated oracle-model isolated-thread
[[ $(state) == "$before" ]]
request 200 '.seed_openai | .method="DELETE" | .body={}'
request 500 '.message'
request 200 '.seed_openai | .path |= sub("openai";"anthropic") | .body.key="personal-anthropic"'
request 200 '.named_pack | .body.selection={kind:"model",modelId:"anthropic/claude-sonnet-4-5"}'
turn anthropic claude-sonnet-4-5
jq -es --slurpfile ref "$fixture" '
  map(select(.method=="POST")) | length==7 and (last |
    {path,model:.body.model,maxTokens:.body.max_tokens,thinking:.body.thinking,stream:.body.stream,status:.response.status}==$ref[0].anthropic)
' "$wire" >/dev/null
request 200 '.named_pack | .body.selection={kind:"model",modelId:"mastra/openai/gpt-4o"}'
turn gateway openai/gpt-4o
jq -es --slurpfile ref "$fixture" '
  map(select(.method=="POST")) | length==8 and (last |
    {path,model:.body.model,stream:.body.stream,status:.response.status,done:(.response.body|contains("[DONE]"))}==$ref[0].gateway)
' "$wire" >/dev/null
custom_request 200 '.save_custom_org'
custom_request 200 '.save_custom_user'
custom_project_body=$(jq -c '.requests.create_project.body' "$custom_fixture")
project_status=$(curl -sS --max-time 15 -X POST -H "Origin: $base" -H 'Content-Type: application/json' \
  --data "$custom_project_body" -o "$root/project-response.json" -w '%{http_code}' "$base$(jq -r '.requests.create_project.path' "$custom_fixture")")
[[ $project_status == 200 || $project_status == 201 ]] || { echo "custom project create returned $project_status" >&2; cat "$root/project-response.json" >&2; exit 1; }
custom_project=$(jq -er '.project.id' "$root/project-response.json")
thread=$(jq -r '.requests.seed_thread.threadId' "$custom_fixture")
session=$(jq -r '.requests.seed_thread.sessionId' "$custom_fixture")
pg "INSERT INTO mastra_threads (id, \"resourceId\", title, metadata, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ('$thread', '$custom_project', 'Custom provider turn', jsonb_build_object('factorySessionId', '$session', 'ownerId', 'mastra-code', 'createdBy', 'mastra-code', 'currentModelId', 'turn-oracle-provider/alpha', 'modelPersistenceVersion', 2), now() AT TIME ZONE 'UTC', now() AT TIME ZONE 'UTC', now(), now())"
connection_id=$(cat /proc/sys/kernel/random/uuid)
repository_id=$(cat /proc/sys/kernel/random/uuid)
source_id=$(cat /proc/sys/kernel/random/uuid)
pg "INSERT INTO factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) VALUES ('$connection_id', '$custom_project', 'github', 'synthetic-loopback-installation', 'local', now())"
pg "INSERT INTO factory_project_repositories (id, connection_id, repository_id, created_at, updated_at) VALUES ('$repository_id', '$connection_id', 'synthetic/custom-provider', now(), now())"
pg "INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, visibility, created_at, updated_at) VALUES ('$source_id', '$session', '$repository_id', '$custom_project', 'local', 'local', 'main', 'main', 'public', now(), now())"
pg "UPDATE factory_projects SET model_scope='factory' WHERE org_id='local' AND id='$custom_project'::uuid"
[[ $(pg "SELECT model_scope FROM factory_projects WHERE org_id='local' AND id='$custom_project'::uuid") == factory ]]
custom_create_session
custom_select turn-oracle-provider
turn custom-org alpha custom-provider-thread
pg "UPDATE factory_projects SET model_scope='user' WHERE org_id='local' AND id='$custom_project'::uuid"
[[ $(pg "SELECT model_scope FROM factory_projects WHERE org_id='local' AND id='$custom_project'::uuid") == user ]]
kill -TERM -- -"$native_pid" 2>/dev/null || true
wait "$native_pid" 2>/dev/null || true
setsid env -i PATH=/nonexistent HOME="$root" TMPDIR="$root" DATABASE_URL="$DATABASE_URL" \
  SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_DISPOSABLE_DB=yes PORT=4127 \
  FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  FACTORY_STATE_SECRET=oracle-local-only "$2" >"$root/native-no-default.log" 2>&1 &
native_pid=$!
hold_track "$native_pid"
for _ in {1..100}; do
  curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1 && break
  kill -0 "$native_pid" || { cat "$root/native-no-default.log" >&2; exit 1; }
  sleep .1
done
custom_create_session
custom_select turn-oracle-provider
turn custom-user alpha custom-provider-thread
custom_history
jq -e '.messages | any((.content|tostring|contains("reply-custom-user [redacted]")))' "$root/history.json" >/dev/null
curl -sSN --max-time 3 -H "Origin: $base" \
  "$base/api/agent-controller/code/sessions/$session/stream?displayState=false" \
  -o "$root/events-custom-error" 2>/dev/null &
error_stream_pid=$!
sleep .1
custom_message_request 200
wait "$error_stream_pid" || [[ $? == 28 ]]
[[ $(cat "$root/events-custom-error") != *"turn-user-key"* ]]
[[ $(cat "$root/events-custom-error") != *"turn-user-header"* ]]
[[ $(cat "$root/events-custom-error") == *"[redacted]"* ]]
custom_history
jq -e '.messages | any((.content|tostring|contains("reply-custom-user [redacted]")))' "$root/history.json" >/dev/null
rows=$(pg "SELECT COALESCE(json_agg(content)::text, '[]') FROM mastra_messages WHERE thread_id='$thread' AND \"resourceId\"='$custom_project'")
[[ $rows != *"turn-user-key"* ]]
[[ $rows != *"turn-user-header"* ]]
[[ $(jq -s '[.[] | select(.method=="POST")] | length' "$wire") == 11 ]]
echo "PASS custom-user SSE error redacted in stream, database and history"
custom_request 200 '.save_custom_org_only'
custom_select turn-oracle-org-only
custom_create_session
before=$(pg "SELECT metadata FROM mastra_threads WHERE id='custom-provider-thread'")
messages_before=$(pg "SELECT count(*) FROM mastra_messages WHERE thread_id='custom-provider-thread' AND \"resourceId\"='$custom_project'")
requests_before=$(jq -s '[.[] | select(.method=="POST")] | length' "$wire")
bad_body=$(jq -c '.requests.message.body | .message=false' "$custom_fixture")
actual=$(curl -sS --max-time 15 -X POST -H "Origin: $base" -H 'Content-Type: application/json' \
  --data "$bad_body" -o "$root/result" -w '%{http_code}' "$base$(jq -r '.requests.message.path' "$custom_fixture")")
[[ $actual == 400 ]] || { echo "invalid custom message returned $actual, expected 400" >&2; cat "$root/result" >&2; exit 1; }
unknown_path="/api/agent-controller/not-code/sessions/$session/messages"
unknown_body=$(jq -c '.requests.message.body' "$custom_fixture")
actual=$(curl -sS --max-time 15 -X POST -H "Origin: $base" -H 'Content-Type: application/json' \
  --data "$unknown_body" -o "$root/result" -w '%{http_code}' "$base$unknown_path")
[[ $actual == 404 ]] || { echo "unknown controller message returned $actual, expected 404" >&2; cat "$root/result" >&2; exit 1; }
custom_message_request 403
[[ $(pg "SELECT metadata FROM mastra_threads WHERE id='custom-provider-thread'") == "$before" ]]
[[ $(pg "SELECT count(*) FROM mastra_messages WHERE thread_id='custom-provider-thread' AND \"resourceId\"='$custom_project'") == "$messages_before" ]]
[[ $(jq -s '[.[] | select(.method=="POST")] | length' "$wire") == "$requests_before" ]]
