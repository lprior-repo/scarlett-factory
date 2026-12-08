#!/usr/bin/env bash
# Park-seeded HTTP oracle for Code Agent tool approval against the shipped Node/Mastra original.
#
# Each scenario seeds a parked run through POST /api/agents/code-agent/stream: the fake provider
# answers with a request_access tool call (require_approval false; the Node runtime parks it when
# the path is outside projectRoot). The run's runId and toolCallId are read from the seed SSE, then
# the resume routes are recorded on that parked run:
#   stream-decline   POST resume-stream resumeData "n"
#   stream-approve   POST resume-stream resumeData "yes"
#   generate-decline POST decline-tool-call-generate
#   generate-approve POST approve-tool-call-generate
# The HTTP code-agent has no resume-generate route; the approve/decline-tool-call-generate pair is the
# non-streaming resume. Each step records the status, normalized body, content headers, the
# mastra_workflow_snapshot rows after the step, and the provider requests it made.
#
# Notes from the registry (rust/parity/factory-mastra-registry.json): the HTTP code-agent exposes
# create/delete/get/list/run workflow, notification_inbox, request_access and task_* only. It has no
# ask_user or submit_plan. Those tools are on the session path (park-approval-resume.json
# providerRequests), so this HTTP oracle cannot park on them.
#
# Output: rust/parity/factory-mastra-api-tool-approval-park-http-oracle.recorded.jsonl (new file;
# an existing file is never overwritten).
#
# usage (inside netns-run.sh): record-park-tool-approval-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY
set -euo pipefail
# Fail closed: refuse unless already inside netns-run.sh (only lo visible), so 127.0.0.1:${SCARLETT_PARITY_PG_PORT:?} is this run's private cluster.
if [[ -n $(awk 'NR>2{sub(/:.*/,""); gsub(/ /,""); if ($0!="lo") print}' /proc/net/dev) ]]; then printf 'Refusing to run outside netns-run.sh\n' >&2; exit 2; fi

run_inner() {
  local server='' fake='' database_url=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/scarlett_rust_parity
  if ! pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null; then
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
    local deadline=$((SECONDS + 15))
    : >"$LAB/original.provider.jsonl"
    setsid env -i PATH="$PATH" HOME="$LAB/home" FAKE_PROVIDER_PORT=4131 \
      FAKE_PROVIDER_LOG="$LAB/original.provider.jsonl" "$FAKE_PROVIDER_SERVER" \
      >"$LAB/original.provider.log" 2>&1 &
    fake=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4131/health >/dev/null 2>&1 && return
      kill -0 "$fake" || { cat "$LAB/original.provider.log" >&2; return 1; }
      sleep .1
    done
    cat "$LAB/original.provider.log" >&2
    printf 'Fake provider was not ready\n' >&2
    return 1
  }
  stop_fake() { kill -TERM -- -"$fake" 2>/dev/null || true; wait "$fake" 2>/dev/null || true; fake=''; }
  start_app() {
    local log="$LAB/original.log" deadline=$((SECONDS + 60))
    setsid env -i PATH="$LAB/bin:$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
      DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=oracle-local-only OPENAI_BASE_URL=http://127.0.0.1:4131/v1 ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1 \
      OPENAI_API_KEY=oracle ANTHROPIC_API_KEY=oracle \
      PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    printf 'Factory server was not ready (original)\n' >&2
    return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }

  # Normalizes a value the same way as the agent-generate template: uuids, timestamps and time keys.
  local norm='def normalize_string: gsub("[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}";"<uuid>")
          | gsub("[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.+-]+Z?";"<timestamp>")
          | gsub("\"date\"[[:space:]]*:[[:space:]]*\"[^\"]*\"";"\"date\":\"<timestamp>\"")
          | gsub("\"(?<timeKey>createdAt|updatedAt|timestamp|startedAt|endedAt)\"[[:space:]]*:[[:space:]]*[0-9]+";"\"\(.timeKey)\":\"<timestamp>\"");
        def norm: if type == "string" then normalize_string elif type == "array" then map(norm) elif type == "object" then with_entries(if .key == "date" and (.value|type) == "string" then .value="<timestamp>" elif (.key|test("^(createdAt|updatedAt|timestamp|startedAt|endedAt)$")) and (.value|type) == "number" then .value="<timestamp>" else .value |= norm end) else . end;'

  # runId and toolCallId of the parked tool call, read from the seed SSE events.
  parked_ids() {
    local ids
    ids=$(grep '^data: ' "$LAB/body" | sed 's/^data: //' | jq -Rc 'fromjson?' | jq -sc '{
      runId: ([.. | objects | select(has("runId")) | .runId | select(type=="string")] | first),
      toolCallId: ([.. | objects | select(has("toolCallId")) | .toolCallId | select(type=="string")] | first)
    }') || return 1
    jq -e '.runId != null and .toolCallId != null' <<<"$ids" >/dev/null || { cat "$LAB/body" >&2; return 1; }
    printf '%s' "$ids"
  }

  # Snapshot rows after a step, normalized the same way as bodies.
  db_rows() {
    psql -X -q -At -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d scarlett_rust_parity \
      -c 'select row_to_json(t)::text from mastra_workflow_snapshot t order by 1' |
      jq -Rsc "$norm"'[split("\n")[] | select(length > 0) | normalize_string | fromjson]'
  }

  # Replay one step. Sets global `record` to the normalized JSON record for this step.
  step() {
    local line=$1 scenario=$2 step_kind=$3 run_id=$4 tool_call_id=$5
    local name method path body status provider_before provider_after
    name=$(jq -r '.name' <<<"$line")
    method=$(jq -r '.method' <<<"$line")
    path=$(jq -r '.path' <<<"$line")
    if jq -e 'has("body")' <<<"$line" >/dev/null; then
      body=$(jq -r '.body' <<<"$line")
    else
      body=$(jq -c --arg runId "$run_id" --arg toolCallId "$tool_call_id" '
        .bodyJson | walk(if type == "string" then gsub("\\{\\{runId\\}\\}"; $runId) | gsub("\\{\\{toolCallId\\}\\}"; $toolCallId) else . end)' <<<"$line")
    fi
    local -a args=(-sS --max-time 30 -N -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
    while IFS= read -r -d '' header; do args+=(-H "$header"); done \
      < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
    args+=(--data-binary "$body")
    if [[ $step_kind == dbdown ]]; then pg_ctl -D "$LAB/pgdata" -t 10 -m fast stop >/dev/null 2>&1 || true; fi
    if [[ $step_kind == dbup ]]; then pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null; fi
    provider_before=$(wc -l <"$LAB/original.provider.jsonl")
    status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
    provider_after=$(wc -l <"$LAB/original.provider.jsonl")
    if [[ $step_kind == dbdown ]]; then printf '[]' >"$LAB/db.json"; else db_rows >"$LAB/db.json"; fi
    tail -n +$((provider_before + 1)) "$LAB/original.provider.jsonl" | head -n $((provider_after - provider_before)) |
      jq -s -c '[.[] | {method,path,body,userAgent}]' >"$LAB/provider.json"
    record=$(jq -nc --arg name "$name" --arg scenario "$scenario" --arg step "$step_kind" --arg path "$path" \
      --argjson status "$status" --arg runId "$run_id" --arg toolCallId "$tool_call_id" \
      --slurpfile db "$LAB/db.json" --slurpfile provider "$LAB/provider.json" \
      --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" "$norm"'
      {name:$name,scenario:$scenario,step:$step,status:$status,
       body:(try ($body|fromjson|norm) catch ($body|normalize_string)),
       headers:($headers|split("\n")|map(sub("\r$";"")|select(test("^[^:]+:"))|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries),
       inputRunId:$runId,inputToolCallId:$toolCallId,db:$db[0],provider:$provider[0]}')
  }

  dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists scarlett_rust_parity
  createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory scarlett_rust_parity
  start_fake
  start_app

  local out="$LAB/records.jsonl" line scenario kind run_id='' tool_call_id='' ids
  : >"$out"
  declare -A seed_run=() seed_call=()
  while IFS= read -r line; do
    [[ -n $line ]] || continue
    scenario=$(jq -r '.scenario // .name' <<<"$line")
    kind=$(jq -r '.step // "resume"' <<<"$line")
    if [[ $kind == seed ]]; then
      step "$line" "$scenario" seed '' ''
      printf '%s\n' "$record" >>"$out"
      ids=$(parked_ids) || { printf 'Seed for %s did not park (no runId/toolCallId in SSE)\n' "$scenario" >&2; return 3; }
      seed_run[$scenario]=$(jq -r '.runId' <<<"$ids")
      seed_call[$scenario]=$(jq -r '.toolCallId' <<<"$ids")
    else
      step "$line" "$scenario" "$kind" "${seed_run[$scenario]:-}" "${seed_call[$scenario]:-}"
      printf '%s\n' "$record" >>"$out"
    fi
  done < "$ORACLE_INPUTS"
  stop_app
  stop_fake
  cp -- "$out" "$RECORDS_OUT"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} LAB=${LAB:?} ORACLE_INPUTS=${ORACLE_INPUTS:?} RECORDS_OUT=${RECORDS_OUT:?} \
    FAKE_PROVIDER_SERVER=${FAKE_PROVIDER_SERVER:?} SCARLETT_PARITY_PG_PORT=${SCARLETT_PARITY_PG_PORT:?} \
    NODE_MAJOR=${NODE_MAJOR:?} run_inner
else
  app=${1:?usage: record-park-tool-approval-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: record-park-tool-approval-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} == yes ]] || { printf 'Refusing without SCARLETT_PARITY_DISPOSABLE_DB=yes\n' >&2; exit 2; }
  [[ ${SCARLETT_PARITY_PG_PORT:-} =~ ^[0-9]+$ ]] || { printf 'Refusing without SCARLETT_PARITY_PG_PORT\n' >&2; exit 2; }
  APP_SOURCE=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  NM_SOURCE=${SCARLETT_NODE_MODULES:-/home/lewis/src/Scarlett/node_modules}
  ORACLE_INPUTS=${ORACLE_INPUTS_FILE:-$ROOT/factory-mastra-api-tool-approval-park-inputs.jsonl}
  OUT=${ORACLE_OUT:-$ROOT/factory-mastra-api-tool-approval-park-http-oracle.recorded.jsonl}
  [[ ! -e $OUT ]] || { printf 'Refusing to overwrite existing %s\n' "$OUT" >&2; exit 2; }
  [[ -f $ORACLE_INPUTS ]] || { printf 'Missing inputs: %s\n' "$ORACLE_INPUTS" >&2; exit 2; }
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  [[ -d $NM_SOURCE ]] || { printf 'Missing shipped app dependencies: %s\n' "$NM_SOURCE" >&2; exit 2; }
  FAKE_PROVIDER_SERVER=$("$ROOT/build-fake-provider.sh")
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node tar; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  NODE_MAJOR=$(node -p 'process.versions.node.split(".")[0]')
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-park-oracle.XXXXXX")
  chmod 700 "$LAB"
  trap 'rm -rf -- "$LAB"' EXIT
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/app" "$LAB/bin"
  for name in python python3 node npm pnpm yarn bun git rg fd fdfind curl wget docker make gcc g++ go rustc cargo; do
    if path=$(type -P "$name"); then printf '#!/bin/sh\nexec %s "$@"\n' "$(realpath -e -- "$path")" >"$LAB/bin/$name" && chmod 755 "$LAB/bin/$name"; fi
  done
  # Stage the app without runtime env files (the template's guard refuses any .env* except .env.example).
  tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
    --exclude=./target --exclude=./rust/target --exclude=./rust/app/target \
    -cf - -C "$APP_SOURCE" . | tar -xf - -C "$LAB/app"
  for file in "$LAB/app"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || rm -f -- "$file"; done
  mkdir -p "$LAB/app/.mastra"
  ln -s "$NM_SOURCE" "$LAB/app/node_modules"
  APP="$LAB/app"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  oracle_status=0
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" \
    --setenv LAB "$LAB" --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" \
    --setenv ORACLE_INPUTS "$ORACLE_INPUTS" --setenv RECORDS_OUT "$LAB/records.out.jsonl" \
    --setenv NODE_MAJOR "$NODE_MAJOR" \
    --setenv SCARLETT_PARITY_PG_PORT "$SCARLETT_PARITY_PG_PORT" \
    --setenv SCARLETT_PARITY_DISPOSABLE_DB yes \
    /bin/bash "$ROOT/record-park-tool-approval-http-oracle.sh" --inner || oracle_status=$?
  if (( oracle_status == 0 )); then
    [[ -e $OUT ]] || cp -- "$LAB/records.out.jsonl" "$OUT"
    jq -c '{name,scenario,step,status,body,inputRunId,inputToolCallId,dbRows:(.db|length),providerCalls:(.provider|length)}' "$OUT"
  fi
  exit "$oracle_status"
fi
