#!/usr/bin/env bash
set -euo pipefail
if [[ -n $(awk 'NR>2{sub(/:.*/,""); gsub(/ /,""); if ($0!="lo") print}' /proc/net/dev) ]]; then printf 'Refusing to run outside netns-run.sh\n' >&2; exit 2; fi

run_inner() {
  local server='' fake='' database_port=${SCARLETT_PARITY_PG_PORT:-54339}
  local database_url="postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:-54339}/scarlett_rust_parity"
  local -a provider_env=() tls_env=()
  case "$PROVIDER_ENDPOINTS" in
    loopback) provider_env=(OPENAI_BASE_URL=http://127.0.0.1:4131/v1 ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1) ;;
    default) ;;
    https-override) provider_env=(OPENAI_BASE_URL=https://provider.test/v1/ ANTHROPIC_BASE_URL=https://provider.test/v1/) ;;
    *) printf 'Unknown PROVIDER_ENDPOINTS: %s\n' "$PROVIDER_ENDPOINTS" >&2; return 2 ;;
  esac
  if [[ ${STREAM_CANCEL_ORACLE:-no} == yes ]]; then
    provider_env=(OPENAI_BASE_URL=http://127.0.0.1:4132/v1)
  fi
  if [[ ${MISTRAL_ORACLE:-no} == yes ]]; then
    provider_env+=(MISTRAL_API_KEY=oracle MISTRAL_BASE_URL=http://127.0.0.1:4131/v1)
  fi
  if [[ $CHAT_ORACLE != no ]]; then
    local name
    for name in DEEPSEEK GROQ OPENROUTER CEREBRAS TOGETHERAI DEEPINFRA; do
      provider_env+=("${name%AI}_API_KEY=oracle" "${name}_BASE_URL=http://127.0.0.1:4131/v1")
    done
  fi
  if [[ $STORED_SIGN_IN != no-key ]]; then provider_env+=(OPENAI_API_KEY=oracle); fi
  if [[ $PROVIDER_ENDPOINTS != loopback ]]; then
    tls_env=(NODE_EXTRA_CA_CERTS="$LAB/ca.pem" SSL_CERT_FILE="$LAB/ca.pem")
  fi
  mkdir -p /tmp/pgs
  if ! pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $database_port -k /tmp/pgs" -l "$LAB/pg.log" start >/dev/null; then
    cat "$LAB/pg.log" >&2
    return 1
  fi
  if ! pg_ctl -D "$LAB/pgdata" status >/dev/null; then
    cat "$LAB/pg.log" >&2
    printf 'Own Postgres is not running; aborting before any createdb/dropdb/app start\n' >&2
    return 1
  fi
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z ${fake:-} ]] || kill -TERM -- -"$fake" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  start_fake() {
    local kind=$1 deadline=$((SECONDS + 15))
    : >"$LAB/$kind.provider.jsonl"
    local -a fake_env=(PATH="$PATH" HOME="$LAB/home" FAKE_PROVIDER_LOG="$LAB/$kind.provider.jsonl")
    if [[ $PROVIDER_ENDPOINTS == loopback ]]; then
      fake_env+=(FAKE_PROVIDER_PORT=4131)
    else
      : >"$LAB/$kind.tls.jsonl"
      fake_env+=(FAKE_PROVIDER_PORT=443 FAKE_PROVIDER_TLS_CERT="$LAB/leaf.pem"
        FAKE_PROVIDER_TLS_KEY="$LAB/leaf.key" FAKE_PROVIDER_TLS_LOG="$LAB/$kind.tls.jsonl")
    fi
    [[ -z ${FAKE_PROVIDER_SCRIPT:-} ]] || fake_env+=(FAKE_PROVIDER_SCRIPT="$FAKE_PROVIDER_SCRIPT")
    setsid env -i "${fake_env[@]}" "$FAKE_PROVIDER_SERVER" \
      >"$LAB/$kind.provider.log" 2>&1 &
    fake=$!
    while (( SECONDS < deadline )); do
      if [[ $PROVIDER_ENDPOINTS == loopback ]]; then
        curl -fsS --max-time 1 http://127.0.0.1:4131/health >/dev/null 2>&1 && return
      elif curl -fsS --max-time 1 --cacert "$LAB/ca.pem" https://provider.test/health >/dev/null 2>&1; then
        [[ $(curl -sS --max-time 2 --cacert "$LAB/ca.pem" -H 'Host: api.openai.com' \
          -o /dev/null -w '%{http_code}' https://provider.test/health) == 421 ]]
        return
      fi
      kill -0 "$fake" || { cat "$LAB/$kind.provider.log" >&2; return 1; }
      sleep .1
    done
    cat "$LAB/$kind.provider.log" >&2
    printf 'Fake provider was not ready (%s)\n' "$kind" >&2
    return 1
  }
  stop_fake() { kill -TERM -- -"$fake" 2>/dev/null || true; wait "$fake" 2>/dev/null || true; fake=''; }
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$LAB/bin:$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT="$database_port" PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only "${provider_env[@]}" "${tls_env[@]}" \
        ANTHROPIC_API_KEY=oracle \
        PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH="$LAB/bin" HOME="$LAB/home" \
        DATABASE_URL="postgres://factory:factory@127.0.0.1:$database_port/scarlett_rust_parity" \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        SCARLETT_MASTRA_NODE_MAJOR="$NODE_MAJOR" \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        "${provider_env[@]}" "${tls_env[@]}" ANTHROPIC_API_KEY=oracle PORT=4127 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    printf 'Factory server was not ready (%s)\n' "$kind" >&2
    return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }
  replay() {
    local fixtures="$ROOT/factory-mastra-api-agent-generate-inputs.jsonl"
    if [[ ${STREAM_MEMORY_ORACLE:-no} == yes ]]; then
      fixtures="$ROOT/factory-mastra-api-agent-stream-memory-inputs.jsonl"
    elif [[ ${MISTRAL_ORACLE:-no} == yes ]]; then
      fixtures="$ROOT/factory-mastra-api-agent-mistral-inputs.jsonl"
    fi
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      local name method path body status
      name=$(jq -r '.name' <<<"$line")
      if [[ $name == observer-restart && ${STREAM_OBSERVER_ORACLE:-no} != no ]]; then
        stop_app
        pg_ctl -D "$LAB/pgdata" -w -t 30 -m fast restart -l "$LAB/pg.log" >/dev/null
        start_app "$kind"
        continue
      fi
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      body=$(jq -r '.body // empty' <<<"$line")
      local -a args=(-sS --max-time 30 -N -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary @-)
      status=$(printf '%s' "$body" | curl "${args[@]}" "http://127.0.0.1:4127$path")
      if [[ $name == memory-multi-turn || $name == memory-anthropic-multi-turn ]]; then
        jq -e --argjson request "$body" '
          [.messages[].id] as $ids |
          all($ids[]; type == "string" and length > 0) and
          ($ids | length) == (($request.messages | length) + 1) and
          ($ids | unique | length) == ($ids | length)
        ' "$LAB/body" >/dev/null || { echo "$kind $name returned missing or duplicate message IDs" >&2; return 1; }
      fi
      if grep -q '"key":"part-error:' "$LAB/body"; then
        "$AGENT_STREAM_ORACLE" --verify-error-estimates <"$LAB/body" >"$LAB/verified-body"
        mv -- "$LAB/verified-body" "$LAB/body"
      fi
      jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        def normalize_string: gsub("[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}";"<uuid>")
          | gsub("[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.+-]+Z?";"<timestamp>")
          | gsub("\"date\"[[:space:]]*:[[:space:]]*\"[^\"]*\"";"\"date\":\"<timestamp>\"")
          | gsub("\"(?<timeKey>createdAt|updatedAt|timestamp|startedAt|endedAt)\"[[:space:]]*:[[:space:]]*[0-9]+";"\"\(.timeKey)\":\"<timestamp>\"");
        def norm: if type == "string" then normalize_string elif type == "array" then map(norm) elif type == "object" then with_entries(if .key == "date" and (.value|type) == "string" then .value="<timestamp>" elif (.key|test("^(createdAt|updatedAt|timestamp|startedAt|endedAt)$")) and (.value|type) == "number" then .value="<timestamp>" else .value |= norm end) else . end;
        {name:$name,status:$status,body:(try ($body|fromjson|norm) catch ($body|normalize_string)),headers:($headers|split("\n")|map(sub("\r$";"")|select(test("^[^:]+:"))|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
    done < "${ORACLE_INPUTS:-$fixtures}"
  }
  if [[ ${STREAM_OBSERVER_ORACLE:-no} != no ]]; then
    source "$ROOT/factory-observer-replay.sh"
    observer_inputs
  fi
  local -a kinds=(original native)
  if [[ ${NATIVE_ONLY:-no} == yes ]]; then
    kinds=(native)
  elif [[ ${ORIGINAL_ONLY:-no} == yes ]]; then
    kinds=(original)
  fi
  for kind in "${kinds[@]}"; do
    dropdb -h 127.0.0.1 -p "$database_port" -U factory --if-exists scarlett_rust_parity
    createdb -h 127.0.0.1 -p "$database_port" -U factory scarlett_rust_parity
    start_fake "$kind"
    start_app "$kind"
    if [[ $STORED_SIGN_IN != no ]]; then
      stop_app
      psql "$database_url" -Xq -v ON_ERROR_STOP=1 <<'SQL'
INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000051','local','local','openai-codex','oauth',
        '{"type":"oauth","access":"synthetic-access-only","refresh":"synthetic-refresh-only","accountId":"synthetic-account","expires":4102444800000}'::json,now(),now());
SQL
      start_app "$kind"
    fi
    if [[ ${STREAM_MEMORY_ORACLE:-no} == yes ]]; then
      psql "$database_url" -Xq -v ON_ERROR_STOP=1 -v thread=stream-long-history-openai <<'SQL'
SET TIME ZONE 'UTC';
SELECT date_trunc('milliseconds', now()) - interval '1 second' AS boundary \gset
INSERT INTO mastra_threads (id, "resourceId", title, "createdAt", "updatedAt")
VALUES (:'thread', 'local', 'Long history', now(), now());
INSERT INTO mastra_observational_memory (
    id, "lookupKey", scope, "resourceId", "threadId", "activeObservations", "originType", config,
    "generationCount", "lastObservedAt", "lastObservedAtZ", "pendingMessageTokens", "totalTokensObserved",
    "observationTokenCount", "isObserving", "isReflecting", "isBufferingObservation", "isBufferingReflection",
    "lastBufferedAtTokens", "createdAt", "updatedAt")
VALUES (:'thread', 'thread:' || :'thread', 'thread', 'local', :'thread', '', 'initial', '{}',
    0, :'boundary', :'boundary', 0, 0, 0, false, false, false, false, 0, now(), now());
WITH history AS (
    SELECT 'history-' || n AS marker, CASE WHEN n % 2 = 0 THEN 'assistant' ELSE 'user' END AS role,
        :'boundary'::timestamptz + CASE WHEN n=-1 THEN 0 ELSE n END * interval '1 millisecond' AS at
    FROM generate_series(-4, 102) n
)
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
SELECT marker, :'thread', json_build_object('format',2,'content',marker,'parts',
    json_build_array(jsonb_build_object('type','text','text',marker) || CASE marker
        WHEN 'history-1' THEN '{"providerMetadata":{"mastra":{"createdAt":1700000000000}}}'::jsonb
        WHEN 'history-2' THEN '{"providerMetadata":{"openai":{"itemId":"fixture-item-id"}}}'::jsonb
        ELSE '{}'::jsonb END))::text, role, 'v2', at, at, 'local'
FROM history;
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
SELECT id, 'local', 'Observed history', '{"mastra":{"om":{"currentTask":"Review the release.","suggestedResponse":"Check the status."}}}', now(), now()
FROM (VALUES ('observed-openai'), ('observed-anthropic'), ('observed-legacy')) AS threads(id);
INSERT INTO mastra_observational_memory (
    id, "lookupKey", scope, "resourceId", "threadId", "activeObservations", "originType", config,
    "generationCount", "lastObservedAt", "lastObservedAtZ", "pendingMessageTokens", "totalTokensObserved",
    "observationTokenCount", "isObserving", "isReflecting", "isBufferingObservation", "isBufferingReflection",
    "lastBufferedAtTokens", "createdAt", "updatedAt")
SELECT id, 'thread:' || id, 'thread', 'local', id,
    CASE WHEN id='observed-legacy' THEN E'🟡 Review  ->  trace.\n\n--- message boundary (2026-10-01T12:00:00.000Z) ---\n\n🟢 Ready.'
        ELSE E'<observation-group id="group-1" range="source-1:source-2" kind="reflection">\n- Ready for review.\n</observation-group>' END,
    'initial', '{}', 0, :'boundary', :'boundary', 0, 57, 22, false, false, false, false, 0, now(), now()
FROM mastra_threads WHERE id IN ('observed-openai', 'observed-anthropic', 'observed-legacy');
INSERT INTO mastra_threads (id, "resourceId", title, "createdAt", "updatedAt")
SELECT id, 'local', id, now(), now() FROM (VALUES ('temporal-edge'), ('temporal-below'), ('temporal-legacy'), ('temporal-reuse-user'), ('temporal-reuse-assistant')) AS t(id);
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
SELECT id || '-previous', id,
    ('{"format":2,"content":"Task started.","parts":[{"type":"text","text":"Task started.","createdAt":1796126400000}]}'::jsonb ||
      CASE WHEN id='temporal-legacy' THEN '{"metadata":"legacy"}'::jsonb ELSE '{}'::jsonb END)::text,
    CASE WHEN id='temporal-reuse-user' THEN 'user' ELSE 'assistant' END, 'v2', '2026-12-01 11:55:00', '2026-12-01 11:55:00+00', 'local'
FROM mastra_threads WHERE id IN ('temporal-edge', 'temporal-below', 'temporal-legacy', 'temporal-reuse-user', 'temporal-reuse-assistant');
SQL
    fi
    if [[ ${STREAM_OBSERVER_ORACLE:-no} == tools ]]; then observer_seed_tools; fi
    if [[ ${STREAM_CANCEL_ORACLE:-no} == yes ]]; then
      [[ -x ${STREAM_CANCEL_DRIVER:-} ]] || { printf 'Missing Rust cancellation oracle driver.\n' >&2; return 2; }
      DATABASE_URL="$database_url" SCARLETT_PARITY_PG_PORT="$database_port" \
        "$STREAM_CANCEL_DRIVER" "$kind" "$database_url" | tee "$LAB/$kind.cancel.jsonl"
    else
      replay >"$LAB/$kind.jsonl"
      if [[ ${STREAM_OBSERVER_ORACLE:-no} != no ]]; then observer_check "$kind"; fi
    fi
    stop_app
    stop_fake
  done
  [[ ${STREAM_CANCEL_ORACLE:-no} != yes ]] || return 0
  if [[ ${STREAM_MEMORY_ORACLE:-no} == yes ]]; then
    jq -es '
      def parts: .body.messages[1].content.parts | map(.type);
      all(.[];
        if .name == "stream-memory-task-anthropic-mixed-readback" then
          parts == ["text","tool-invocation","step-start"]
        elif .name == "stream-memory-task-anthropic-tool-first-readback" then
          parts == ["tool-invocation","step-start","text","step-start"]
        else true end)
    ' "$LAB/original.jsonl" >/dev/null || { echo "Missing mixed Anthropic text or tool result in original readback" >&2; return 1; }
  fi
  if [[ ${ORIGINAL_ONLY:-no} != yes ]]; then
    for kind in original native; do
      "$AGENT_STREAM_ORACLE" <"$LAB/$kind.jsonl" >"$LAB/$kind.normalized.jsonl"
      local requests="$LAB/$kind.provider.jsonl"
      if [[ ${STREAM_OBSERVER_ORACLE:-no} != no ]]; then
        observer_compare "$kind"
        requests="$LAB/$kind.compared.jsonl"
      fi
      jq -s -cS '[.[] | {method,path,body,userAgent}]' "$requests" >"$LAB/$kind.provider.json"
    done
    diff -u "$LAB/original.normalized.jsonl" "$LAB/native.normalized.jsonl"
    diff -u "$LAB/original.provider.json" "$LAB/native.provider.json"
    provider_calls=$(jq -s length "$LAB/original.provider.jsonl")
    if [[ $CHAT_ORACLE != no ]]; then
      local count=66
      if [[ $CHAT_ORACLE == edges ]]; then
        count=60
        jq -es --slurpfile captured "$ROOT/../app/tests/fixtures/agent-chat-replies.jsonl" '
          map({name,result:{status,body:(.body|{text,finishReason,usage,providerMetadata,error}|with_entries(select(.value!=null)))}})
          == ($captured | map({name,result}))' "$LAB/native.jsonl" >/dev/null
      else
        jq -es 'length == 66 and all(.[]; .status == 200)' "$LAB/native.jsonl" >/dev/null
      fi
      for kind in original native; do
        jq -es --argjson n "$count" 'length == $n and all(.[]; .response.status == 200)' "$LAB/$kind.provider.jsonl" >/dev/null
      done
    fi
    if [[ $STORED_SIGN_IN == no-key ]]; then
      (( provider_calls == 0 ))
    elif [[ $STORED_SIGN_IN == with-key ]]; then
      jq -es 'length == 7 and all(.[]; .path == "/v1/responses" and .authorization == "Bearer oracle")' "$LAB/native.tls.jsonl" >/dev/null
    fi
    if [[ $PROVIDER_ENDPOINTS != loopback ]]; then
      diff -u "$LAB/original.tls.jsonl" "$LAB/native.tls.jsonl"
      if (( provider_calls > 0 )); then
        if [[ $PROVIDER_ENDPOINTS == default ]]; then
          jq -es 'any(.[]; .host == "api.openai.com" and .path == "/v1/responses" and .authorization == "Bearer oracle")
            and any(.[]; .host == "api.anthropic.com" and .path == "/v1/messages" and .apiKey == "oracle" and .anthropicVersion == "2023-06-01")' \
            "$LAB/native.tls.jsonl" >/dev/null
        else
          jq -es 'length > 0 and all(.[]; .host == "provider.test")' "$LAB/native.tls.jsonl" >/dev/null
        fi
      fi
    fi
    if (( provider_calls > 0 )); then
      jq -e 'length > 0 and all(.[]; (.userAgent | length) == 1 and (.userAgent[0] | length) > 0)' \
        "$LAB/original.provider.json" >/dev/null
    else
      [[ $(jq -s length "$LAB/native.provider.jsonl") == 0 ]]
    fi
    printf 'Matched %s agent generate/stream HTTP cases and provider requests against the shipped original.\n' \
      "$(jq -s length "$LAB/original.jsonl")"
  else
    jq -c '{name,status,body:(if (.name|startswith("generate-") or startswith("stream-")) and (.body|type=="object") then {text:.body.text,finishReason:.body.finishReason,usage:.body.usage,stepCount:(.body.steps|length)} else .body end)}' "$LAB/original.jsonl"
    printf '%s\n' '--- provider requests (payload contents withheld) ---'
    jq -cS '(.body.input // .body.messages // []) as $input | {method,path,model:.body.model,stream:(.body.stream // false),inputRoles:($input|map(.role)),inputLengths:($input|map(if .content|type=="string" then (.content|length) else null end)),toolCount:(.body.tools|length)}' "$LAB/original.provider.jsonl"
  fi
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} FAKE_PROVIDER_SERVER=${FAKE_PROVIDER_SERVER:?} NODE_MAJOR=${NODE_MAJOR:?} ORIGINAL_ONLY=${ORIGINAL_ONLY:-no} NATIVE_ONLY=${NATIVE_ONLY:-no} PROVIDER_ENDPOINTS=${PROVIDER_ENDPOINTS:?} run_inner
else
  app=${1:?usage: run-factory-mastra-api-agent-generate-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-agent-generate-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP_SOURCE=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  FAKE_PROVIDER_SERVER=$("$ROOT/build-fake-provider.sh")
  if [[ -z ${AGENT_STREAM_ORACLE:-} ]]; then
    AGENT_STREAM_ORACLE=$(cargo build --locked --manifest-path "$ROOT/../parity-harness-rs/Cargo.toml" \
      --bin agent-stream --message-format=json-render-diagnostics | jq -er 'select(.target.name=="agent-stream" and .executable).executable')
  fi
  if [[ ${STREAM_CANCEL_ORACLE:-no} == yes ]]; then
    STREAM_CANCEL_DRIVER=$(cargo build --locked --manifest-path "$ROOT/../app/Cargo.toml" \
      --bin factory-oracle-stream-cancel --message-format=json-render-diagnostics \
      | jq -er 'select(.target.name=="factory-oracle-stream-cancel" and .executable).executable')
    [[ -x $STREAM_CANCEL_DRIVER ]] || { printf 'Rust cancellation oracle is not executable: %s\n' "$STREAM_CANCEL_DRIVER" >&2; exit 2; }
  else
    STREAM_CANCEL_DRIVER=
  fi
  [[ -x $AGENT_STREAM_ORACLE ]] || exit 2
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  if [[ ${NATIVE_ONLY:-no} != yes ]]; then
    [[ -d $APP_SOURCE/node_modules ]] || { printf 'Missing shipped app dependencies: %s/node_modules\n' "$APP_SOURCE" >&2; exit 2; }
  fi
  for file in "$APP_SOURCE"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }; done
  if [[ ${NATIVE_ONLY:-no} == yes ]]; then
    [[ ${STREAM_CANCEL_ORACLE:-no} == yes ]] || { printf 'Native-only harness is limited to stream cancellation.\n' >&2; exit 2; }
    for tool in bwrap initdb pg_ctl createdb dropdb curl jq tar; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  else
    for tool in bwrap initdb pg_ctl createdb dropdb curl jq npm node tar; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  fi
  if [[ ${MISTRAL_ORACLE:-no} == yes && ( ${PROVIDER_ENDPOINTS:-loopback} != loopback || ${STREAM_MEMORY_ORACLE:-no} == yes || ${STREAM_CANCEL_ORACLE:-no} == yes ) ]]; then
    printf 'The Mistral replay requires the dedicated loopback provider.\n' >&2
    exit 2
  fi
  if [[ ${STREAM_CANCEL_ORACLE:-no} == yes && ( ${PROVIDER_ENDPOINTS:-loopback} != loopback || ${STREAM_MEMORY_ORACLE:-no} == yes || -n ${ORACLE_INPUTS:-} ) ]]; then
    printf 'The cancellation replay needs its own loopback provider and inputs.\n' >&2
    exit 2
  fi
  if [[ ${STREAM_MEMORY_ORACLE:-no} == yes || ${STREAM_CANCEL_ORACLE:-no} == yes ]]; then
    command -v psql >/dev/null || { printf 'Missing required tool: psql\n' >&2; exit 2; }
  fi
  if [[ ${NATIVE_ONLY:-no} == yes ]]; then
    NODE_MAJOR=${SCARLETT_MASTRA_NODE_MAJOR:-24}
  else
    NODE_MAJOR=$(node -p 'process.versions.node.split(".")[0]')
  fi
  LAB=$(mktemp -d "${TMPDIR:?}/factory-agent-generate.XXXXXX")
  chmod 700 "$LAB"
  trap 'rm -rf -- "$LAB"' EXIT
  mkdir -p "$LAB/home" /tmp/pgs "$LAB/mastra" "$LAB/app"
  if [[ -n ${ORACLE_FASTEMBED_MODEL:-} ]]; then
    cache="$LAB/home/.cache/mastra/fastembed-models/fast-bge-small-en-v1.5"
    mkdir -p "$cache"
    cp --reflink=auto "$ORACLE_FASTEMBED_MODEL"/{config.json,model_optimized.onnx,special_tokens_map.json,tokenizer.json,tokenizer_config.json} "$cache/"
  fi
  mkdir -p "$LAB/bin"
  for name in python python3 node npm pnpm yarn bun git rg fd fdfind curl wget docker make gcc g++ go rustc cargo; do
    if [[ ${NATIVE_ONLY:-no} == yes && $name =~ ^(python|python3|node|npm|pnpm|yarn|bun)$ ]]; then continue; fi
    if path=$(type -P "$name"); then printf '#!/bin/sh\nexec %s "$@"\n' "$(realpath -e -- "$path")" >"$LAB/bin/$name" && chmod 755 "$LAB/bin/$name"; fi
  done
  if [[ ${NATIVE_ONLY:-no} == yes ]]; then
    mkdir -p "$LAB/app/.mastra"
  else
    tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
      -cf - -C "$APP_SOURCE" . | tar -xf - -C "$LAB/app"
    mkdir -p "$LAB/app/.mastra"
    ln -s "$APP_SOURCE/node_modules" "$LAB/app/node_modules"
  fi
  APP="$LAB/app"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  endpoint_mode=${PROVIDER_ENDPOINTS:-loopback}
  if [[ ${CHAT_ORACLE:-no} != no ]]; then
    [[ $CHAT_ORACLE == yes || $CHAT_ORACLE == edges ]] || exit 2
    [[ $endpoint_mode == loopback && ${MISTRAL_ORACLE:-no} == no && ${STREAM_MEMORY_ORACLE:-no} == no &&
       ${STREAM_CANCEL_ORACLE:-no} == no && ${STREAM_OBSERVER_ORACLE:-no} == no && -z ${ORACLE_INPUTS:-} ]] || exit 2
    ORACLE_INPUTS="$LAB/chat.jsonl"
    jq -c --arg mode "$CHAT_ORACLE" '
      select($mode != "edges" or (.path | endswith("/generate"))) |
      ({deepseek:["deepseek-chat","deepseek-v4-flash"],groq:["llama-3.3-70b-versatile","llama-3.1-8b-instant"],
       openrouter:["openai/gpt-4o-mini","mistralai/mistral-small"],cerebras:["llama3.1-8b","gpt-oss-120b"],
       togetherai:["meta-llama/Llama-3.3-70B-Instruct-Turbo","Qwen/Qwen3-32B"],
       deepinfra:["meta-llama/Llama-3.3-70B-Instruct","Qwen/Qwen3-32B"]}
      | to_entries[]) as $p | .name |= gsub("mistral";$p.key) |
      .body |= (fromjson | .model = ($p.key + "/" + $p.value[if .model|contains("large") then 1 else 0 end]) | tojson)
    ' "$ROOT/factory-mastra-api-agent-mistral-inputs.jsonl" >"$ORACLE_INPUTS"
    if [[ $CHAT_ORACLE == edges ]]; then
      jq -c '.name += "-fields"' "$ORACLE_INPUTS" >"$LAB/chat-fields.jsonl"
      cat "$LAB/chat-fields.jsonl" >>"$ORACLE_INPUTS"
      FAKE_PROVIDER_SCRIPT="$LAB/chat-responses.json"
      jq -s 'map({kind:"error",status:200,body:.providerResponse,expectHeaders:{authorization:"Bearer oracle"}})' \
        "$ROOT/../app/tests/fixtures/agent-chat-replies.jsonl" >"$FAKE_PROVIDER_SCRIPT"
    elif [[ -z ${FAKE_PROVIDER_SCRIPT:-} ]]; then
      FAKE_PROVIDER_SCRIPT="$LAB/chat-responses.json"
      jq -s 'to_entries | map({kind:"text",text:"authenticated-\(.key)",expectHeaders:{authorization:"Bearer oracle"}})' \
        "$ORACLE_INPUTS" >"$FAKE_PROVIDER_SCRIPT"
    fi
  fi
  if [[ ${STORED_SIGN_IN:-no} != no ]]; then
    [[ $STORED_SIGN_IN == with-key || $STORED_SIGN_IN == no-key ]] || exit 2
    [[ ${STREAM_MEMORY_ORACLE:-no} == no && ${STREAM_CANCEL_ORACLE:-no} == no && ${MISTRAL_ORACLE:-no} == no && -z ${ORACLE_INPUTS:-} ]] || exit 2
    endpoint_mode=https-override
    ORACLE_INPUTS="$LAB/sign-in.jsonl"
    jq -c '
      if .name == "generate-workflow-builder" or .name == "stream-workflow-builder" then
        ., (.body |= (fromjson | .model="openai/gpt-5.4" | tojson) | .name += "-gpt54")
      else select(.name == "generate-code-agent-memory-local" or .name == "generate-code-agent-memory-local-second"
        or .name == "generate-code-agent-openai" or .name == "stream-code-agent-openai") end
    ' "$ROOT/factory-mastra-api-agent-generate-inputs.jsonl" >"$ORACLE_INPUTS"
    [[ $(wc -l <"$ORACLE_INPUTS") == 8 ]]
    if [[ $STORED_SIGN_IN == with-key ]]; then
      jq -c 'select(.name == "stream-memory-openai-first" or .name == "stream-memory-openai-thread"
        or .name == "stream-memory-openai-first-read")' "$ROOT/factory-mastra-api-agent-stream-memory-inputs.jsonl" >>"$ORACLE_INPUTS"
      [[ $(wc -l <"$ORACLE_INPUTS") == 11 ]]
    fi
  fi
  tls_sandbox=()
  sandbox_devices=(--dev /dev)
  case "$endpoint_mode" in
    loopback) ;;
    default|https-override)
      command -v openssl >/dev/null
      openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=Scarlett Oracle CA' \
        -keyout "$LAB/ca.key" -out "$LAB/ca.pem" >"$LAB/cert.log" 2>&1
      openssl req -newkey rsa:2048 -nodes -subj '/CN=provider.test' \
        -keyout "$LAB/leaf.key" -out "$LAB/leaf.csr" >>"$LAB/cert.log" 2>&1
      printf 'subjectAltName=DNS:api.openai.com,DNS:api.anthropic.com,DNS:provider.test\nextendedKeyUsage=serverAuth\n' >"$LAB/leaf.ext"
      openssl x509 -req -in "$LAB/leaf.csr" -CA "$LAB/ca.pem" -CAkey "$LAB/ca.key" \
        -set_serial 1 -days 1 -extfile "$LAB/leaf.ext" -out "$LAB/leaf.pem" >>"$LAB/cert.log" 2>&1
      printf '127.0.0.1 localhost api.openai.com api.anthropic.com provider.test\n::1 localhost\n' >"$LAB/hosts"
      awk '/^hosts:/ {print "hosts: files"; next} {print}' /etc/nsswitch.conf >"$LAB/nsswitch.conf"
      tls_sandbox=(--unshare-user --cap-add CAP_NET_BIND_SERVICE
        --ro-bind "$LAB/hosts" /etc/hosts --ro-bind "$LAB/nsswitch.conf" /etc/nsswitch.conf)
      sandbox_devices=(--tmpfs /dev --tmpfs /dev/shm --dev-bind /dev/null /dev/null
        --dev-bind /dev/zero /dev/zero --dev-bind /dev/urandom /dev/urandom
        --dev-bind /dev/random /dev/random --symlink /proc/self/fd /dev/fd)
      ;;
    *) printf 'Unknown PROVIDER_ENDPOINTS: %s\n' "$endpoint_mode" >&2; exit 2 ;;
  esac
  oracle_status=0
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /tmp --bind "$LAB" "$LAB" \
    "${tls_sandbox[@]}" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc "${sandbox_devices[@]}" \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" --setenv TMPDIR "$LAB" \
    --setenv CARGO_TARGET_DIR "${CARGO_TARGET_DIR:-$LAB/cargo-target}" \
    --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" --setenv FAKE_PROVIDER_SCRIPT "${FAKE_PROVIDER_SCRIPT:-}" \
    --setenv AGENT_STREAM_ORACLE "$AGENT_STREAM_ORACLE" \
    --setenv STREAM_CANCEL_DRIVER "$STREAM_CANCEL_DRIVER" \
    --setenv SCARLETT_PARITY_PG_PORT "${SCARLETT_PARITY_PG_PORT:-54339}" \
    --setenv NODE_MAJOR "$NODE_MAJOR" \
    --setenv ORIGINAL_ONLY "${ORIGINAL_ONLY:-no}" \
    --setenv NATIVE_ONLY "${NATIVE_ONLY:-no}" \
    --setenv MISTRAL_ORACLE "${MISTRAL_ORACLE:-no}" \
    --setenv CHAT_ORACLE "${CHAT_ORACLE:-no}" \
    --setenv STORED_SIGN_IN "${STORED_SIGN_IN:-no}" \
    --setenv STREAM_CANCEL_ORACLE "${STREAM_CANCEL_ORACLE:-no}" \
    --setenv STREAM_OBSERVER_ORACLE "${STREAM_OBSERVER_ORACLE:-no}" \
    --setenv STREAM_MEMORY_ORACLE "${STREAM_MEMORY_ORACLE:-no}" \
    --setenv SCARLETT_PARITY_DISPOSABLE_DB yes \
    --setenv PROVIDER_ENDPOINTS "$endpoint_mode" \
    --setenv ORACLE_INPUTS "${ORACLE_INPUTS:-}" \
    /bin/bash "$ROOT/run-factory-mastra-api-agent-generate-http-oracle.sh" --inner || oracle_status=$?
  if [[ -n ${ORACLE_ARTIFACT_DIR:-} ]]; then
    mkdir -p -- "$ORACLE_ARTIFACT_DIR"
    shopt -s nullglob
    artifacts=("$LAB"/*.jsonl)
    if (( ${#artifacts[@]} )); then cp -- "${artifacts[@]}" "$ORACLE_ARTIFACT_DIR"/; fi
  fi
  exit "$oracle_status"
fi
