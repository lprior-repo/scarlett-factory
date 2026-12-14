#!/usr/bin/env bash
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd -P)
source "$here/lib/hold-run.sh"
[[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} == yes &&
   ${DATABASE_URL:-} == postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:-54339}/scarlett_rust_parity ]] || exit 2
root=$(mktemp -d "$1/model-turn.XXXXXX")
fixture=$here/../app/tests/fixtures/session-model-turn.json
provider=http://127.0.0.1:4131
base=http://127.0.0.1:4127
wire=$root/wire.jsonl
trap hold_cleanup EXIT
jq '[ "deep","changed","deleted","explicit","default","isolated" ] | map({
  kind:"text",text:("reply-"+.),expectHeaders:{authorization:("Bearer "+(if .=="isolated" then "runtime" else "synthetic-oracle-only" end))}
}) + [{kind:"text",text:"reply-anthropic",expectHeaders:{"x-api-key":"personal-anthropic"}},{kind:"text",text:"reply-gateway",expectHeaders:{authorization:"Bearer synthetic-gateway"}}]' -n > "$root/script.json"
setsid env -i HOME="$root" FAKE_PROVIDER_PORT=4131 FAKE_PROVIDER_LOG="$wire" \
  FAKE_PROVIDER_SCRIPT="$root/script.json" "$("$here/build-fake-provider.sh")" >"$root/fake.log" 2>&1 &
hold_track "$!"
setsid env -i PATH=/nonexistent MASTRACODE_UI_DIST="${MASTRACODE_UI_DIST:-}" HOME="$root" TMPDIR="$root" DATABASE_URL="$DATABASE_URL" \
  SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_DISPOSABLE_DB=yes PORT=4127 \
  FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  FACTORY_STATE_SECRET=oracle-local-only MASTRA_GATEWAY_URL="$provider" MASTRA_AUTO_REFRESH_PROVIDERS=false OPENAI_BASE_URL="$provider/v1" ANTHROPIC_BASE_URL="$provider/v1" \
  SCARLETT_TURN_PROVIDER_URL="$provider/v1" SCARLETT_TURN_PROVIDER_KEY=runtime \
  SCARLETT_TURN_MODEL=oracle-model "$2" >"$root/native.log" 2>&1 &
hold_track "$!"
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
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -c "$1"; }
state() { pg "SELECT metadata FROM mastra_threads WHERE id='model-selection-thread'"; }
turn() {
  local label=$1 model=$2 thread=${3:-model-selection-thread} path=/v1/responses
  if [[ $label == gateway ]]; then path=/v1/chat/completions; fi
  if [[ $label == anthropic ]]; then path=/v1/messages; fi
  if [[ $label == isolated ]]; then
    path=/v1/chat/completions
    request 200 '.message | .path |= sub("model-selection-session";"isolated")'
  else
    request 200 '.message'
  fi
  for _ in {1..100}; do
    if [[ $(pg "SELECT count(*) FROM mastra_messages WHERE thread_id='$thread' AND \"resourceId\"='local'
      AND role='assistant' AND content::jsonb->'parts' @> '[{\"type\":\"text\",\"text\":\"reply-$label\"}]'") == 1 ]]; then
      jq -es --arg model "$model" --arg path "$path" --arg label "$label" '
        map(select(.body.stream == true)) | last |
        .path==$path and .body.model==$model and .response.status==200 and
        (.response.body | contains("reply-"+$label)) and
        (if $path=="/v1/responses" then (.response.body|contains("response.completed")) elif $path=="/v1/messages" then (.response.body|contains("message_stop")) else true end)
      ' "$wire" >/dev/null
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
