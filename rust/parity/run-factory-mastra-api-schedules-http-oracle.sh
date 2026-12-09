#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server='' fake='' database_url=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  local -a kinds=(original native)
  if [[ ${ORIGINAL_ONLY:-no} == yes ]]; then kinds=(original); fi
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z ${fake:-} ]] || kill -TERM -- -"$fake" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  start_fake() {
    local kind=$1 deadline=$((SECONDS + 15))
    : >"$LAB/$kind.provider.jsonl"
    setsid env -i PATH="$PATH" HOME="$LAB/home" FAKE_PROVIDER_PORT=4131 \
      FAKE_PROVIDER_LOG="$LAB/$kind.provider.jsonl" "$FAKE_PROVIDER_SERVER" \
      >"$LAB/$kind.provider.log" 2>&1 &
    fake=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4131/health >/dev/null 2>&1 && return
      kill -0 "$fake" || { cat "$LAB/$kind.provider.log" >&2; return 1; }
      sleep .1
    done
    cat "$LAB/$kind.provider.log" >&2
    printf 'Fake provider was not ready (%s)\n' "$kind" >&2
    return 1
  }
  stop_fake() {
    kill -TERM -- -"$fake" 2>/dev/null || true
    wait "$fake" 2>/dev/null || true
    fake=''
  }
  wait_for_schedule_trigger() {
    local trigger_path=${1%/run}/triggers deadline=$((SECONDS + 10)) count
    while (( SECONDS < deadline )); do
      count=$(curl -fsS --max-time 1 "http://127.0.0.1:4127$trigger_path" | jq -r '.triggers | length' 2>/dev/null) || count=0
      if [[ $count =~ ^[0-9]+$ ]] && (( count > 0 )); then return 0; fi
      sleep .05
    done
    printf 'Schedule trigger was not recorded (%s)\n' "$trigger_path" >&2
    return 1
  }
  assert_no_fake_request() {
    local kind=$1 count
    count=$(jq -s 'length' "$LAB/$kind.provider.jsonl")
    if (( count != 0 )); then
      printf 'Expected no scheduled-agent provider requests, got %s (%s)\n' "$count" "$kind" >&2
      return 1
    fi
  }
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only OPENAI_BASE_URL=http://127.0.0.1:4131/v1 OPENAI_API_KEY=oracle \
        PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        OPENAI_BASE_URL=http://127.0.0.1:4131/v1 OPENAI_API_KEY=oracle PORT=4127 \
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
  stop_app() {
    kill -TERM -- -"$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=''
  }
  replay() {
    local input=${1:-$ROOT/factory-mastra-api-schedules-inputs.jsonl}
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      body=$(jq -r '.body // empty' <<<"$line")
      local max_time=10
      [[ $path != /api/background-tasks/stream ]] || max_time=1
      local -a args=(-sS --max-time "$max_time" -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      : >"$LAB/headers"
      : >"$LAB/body"
      if [[ $path == /api/background-tasks/stream ]]; then
        status=$(curl "${args[@]}" "http://127.0.0.1:4127$path" 2>/dev/null || [[ $? == 28 ]])
      else
        status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      fi
      # A run may legitimately record no trigger (worker throws before recording); the persisted table dump is the comparison.
      if [[ $method == POST && $path == */run && $status == 200 ]]; then wait_for_schedule_trigger "$path" || true; fi
      table_state=null
      if [[ ${DUMP_SCHEDULE_TABLES:-no} == yes ]]; then
        table_state=$(psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -Atc \
          "SELECT jsonb_build_object('schedules', COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM mastra_schedules AS s), '[]'::jsonb), 'triggers', COALESCE((SELECT jsonb_agg(to_jsonb(t) ORDER BY t.id) FROM mastra_schedule_triggers AS t), '[]'::jsonb), 'threads', COALESCE((SELECT jsonb_agg(jsonb_build_object('id', th.id, 'resourceId', th.\"resourceId\", 'title', th.title, 'metadata', th.metadata, 'updatedAfterCreated', th.\"updatedAt\" >= th.\"createdAt\") ORDER BY th.\"resourceId\", th.title, th.metadata::text, th.id, (th.\"updatedAt\" >= th.\"createdAt\")) FROM mastra_threads AS th), '[]'::jsonb), 'messages', COALESCE((SELECT jsonb_agg(jsonb_build_object('threadId', m.thread_id, 'resourceId', m.\"resourceId\", 'role', m.role, 'type', m.type, 'content', m.content) ORDER BY m.thread_id, m.role, m.type, m.content, m.\"resourceId\") FROM mastra_messages AS m), '[]'::jsonb), 'workflowRuns', COALESCE((SELECT jsonb_agg(jsonb_build_object('workflowName', r.workflow_name, 'status', r.status, 'threadId', r.\"threadId\", 'resourceId', r.\"resourceId\", 'lastSeq', r.\"lastSeq\") ORDER BY r.workflow_name, r.status, r.\"threadId\", r.\"lastSeq\", r.\"resourceId\") FROM mastra_workflow_runs AS r), '[]'::jsonb), 'workflowSnapshots', COALESCE((SELECT jsonb_agg(jsonb_build_object('workflowName', w.workflow_name, 'resourceId', w.\"resourceId\") ORDER BY w.workflow_name, w.\"resourceId\") FROM mastra_workflow_snapshot AS w), '[]'::jsonb), 'backgroundTasks', COALESCE((SELECT jsonb_agg(jsonb_build_object('toolName', b.tool_name, 'agentId', b.agent_id, 'status', b.status, 'threadId', b.thread_id, 'resourceId', b.resource_id) ORDER BY b.tool_name, b.agent_id, b.status, b.thread_id, b.resource_id) FROM mastra_background_tasks AS b), '[]'::jsonb))::text")
      fi
      jq -nc --arg name "$name" --argjson status "$status" --argjson table_state "$table_state" \
        --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {name:$name,status:$status,body:((if $body == "" then null else ($body|try fromjson catch $body) end) | if ($name == "schedule-fixture-resume" or ($name|test("^cron-next-.*-resume$")) or $name == "schedule-fixture-update" or $name == "schedule-fixture-read-after-update") then del(.updatedAt) elif $name == "schedule-static-agent-create" then del(.createdAt,.updatedAt,.createdAtZ,.updatedAtZ,.activeVersionId,.resolvedVersionId,.versionId) elif ($name|test("^(schedule-run-fixture|schedule-agent-run-fixture|schedule-code-agent[a-z-]*-run-fixture|schedule-workflow-builder[a-z-]*-run-fixture)-run$")) then del(.claimId,.scheduledFireAt) elif ($name|test("^(schedule-run-fixture|schedule-agent-run-fixture|schedule-code-agent[a-z-]*-run-fixture|schedule-workflow-builder[a-z-]*-run-fixture)-triggers")) then (.triggers |= map(del(.id,.runId,.scheduledFireAt,.actualFireAt))) else . end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}
        + (if $table_state == null then {} else {tables:($table_state | .schedules |= map(del(.last_run_id,.last_fire_at)) | .triggers |= map(del(.id,.run_id,.scheduled_fire_at,.actual_fire_at)) | .triggers |= sort_by(.schedule_id,.outcome,.trigger_kind,(.error // ""),(.parent_trigger_id // ""),((.metadata // null)|tostring)))} end)'
    done <"$input"
  }
  for kind in "${kinds[@]}"; do
    dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    start_fake "$kind"
    start_app "$kind"
    replay >"$LAB/$kind.jsonl"
    curl -fsS http://127.0.0.1:4127/api/schedules >/dev/null
    curl -fsS http://127.0.0.1:4127/api/schedules/schedule-fixture/triggers >/dev/null
    psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -v ON_ERROR_STOP=1 \
      -f "$ROOT/factory-mastra-api-schedules-fixtures.sql" >/dev/null
    DUMP_SCHEDULE_TABLES=yes replay "$ROOT/factory-mastra-api-schedules-mutations-inputs.jsonl" \
      >"$LAB/$kind-mutations.jsonl"
    jq -e -s '
      def row($name): [.[] | select(.name == $name)];
      def fixture($line): [$line.tables.schedules[] | select(.id == "schedule-fixture")];
      (row("cron-update-bad-timezone-pre-read")) as $pre
      | (row("cron-update-bad-timezone")) as $patch
      | (row("cron-update-bad-timezone-read")) as $post
      | ($pre | length) == 1 and ($patch | length) == 1 and ($post | length) == 1
      and $pre[0].status == 200 and $post[0].status == 200
      and $pre[0].body.updatedAt != null
      and $pre[0].body.updatedAt == $post[0].body.updatedAt
      and (fixture($pre[0]) | length) == 1 and (fixture($patch[0]) | length) == 1 and (fixture($post[0]) | length) == 1
      and fixture($pre[0])[0].updated_at == fixture($patch[0])[0].updated_at
      and fixture($patch[0])[0].updated_at == fixture($post[0])[0].updated_at
    ' "$LAB/$kind-mutations.jsonl" >/dev/null || {
      printf 'Rejected cron-update-bad-timezone PATCH changed schedule-fixture in the %s run\n' "$kind" >&2
      exit 1
    }
    for file in "$LAB/$kind.jsonl" "$LAB/$kind-mutations.jsonl"; do
      jq -c 'if (.name == "cron-update-bad-timezone-pre-read" or .name == "cron-update-bad-timezone-read") then del(.body.updatedAt) else . end | if .tables then .tables.schedules |= map(del(.updated_at)) else . end' "$file" >"$file.masked" && mv "$file.masked" "$file"
    done
    assert_no_fake_request "$kind"
    stop_app
    stop_fake
  done
  if ! jq -e -s '
    [.[] | select(.name == "schedule-agent-run-fixture-run")] as $agent_run
    | [.[] | select(.name == "schedule-agent-run-fixture-triggers")] as $agent_triggers
    | [.[] | select(.name == "schedule-code-agent-run-fixture-run")] as $code_run
    | [.[] | select(.name == "schedule-code-agent-run-fixture-triggers")] as $code_triggers
    | ($agent_run | length) == 1
      and $agent_run[0].status == 200
      and $agent_run[0].body == {scheduleId: "schedule-agent-run-fixture"}
      and ($agent_triggers | length) == 1
      and $agent_triggers[0].body.triggers == [{
        scheduleId: "schedule-agent-run-fixture",
        outcome: "failed",
        triggerKind: "manual",
        error: "agent \"schedule-static-agent\" no longer registered"
      }]
      and ($code_run | length) == 1
      and $code_run[0].status == 200
      and $code_run[0].body == {scheduleId: "schedule-code-agent-run-fixture"}
      and ($code_triggers | length) == 1
      and $code_triggers[0].body.triggers == [{
        scheduleId: "schedule-code-agent-run-fixture",
        outcome: "failed",
        triggerKind: "manual",
        error: "No model available: this run started without a controller session context, so no model selection could be resolved."
      }]
      and ([.[] | select(.name == "schedule-workflow-builder-thread-run-fixture-triggers")][0].body.triggers | map({scheduleId,outcome,triggerKind,error})) == [{
        scheduleId: "schedule-workflow-builder-thread-run-fixture",
        outcome: "failed",
        triggerKind: "manual",
        error: "No model available: this run started without a controller session context, so no model selection could be resolved."
      }]
      and ([.[] | select(.name == "schedule-workflow-builder-missing-thread-run-fixture-triggers")][0].body.triggers | map({scheduleId,outcome,triggerKind,error})) == [{
        scheduleId: "schedule-workflow-builder-missing-thread-run-fixture",
        outcome: "failed",
        triggerKind: "manual",
        error: "No model available: this run started without a controller session context, so no model selection could be resolved."
      }]
  ' "$LAB/original-mutations.jsonl" >/dev/null; then
    printf 'Expected failed manual triggers for unregistered and model-less agents in the shipped original\n' >&2
    return 1
  fi
  if [[ ${ORIGINAL_ONLY:-no} != yes ]]; then
  if ! diff -u <(jq -cS '[.[] | {method,path,body}]' "$LAB/original.provider.jsonl") \
      <(jq -cS '[.[] | {method,path,body}]' "$LAB/native.provider.jsonl"); then
    printf 'Native scheduled-agent provider requests diverged from the shipped original\n' >&2
    return 1
  fi
  if ! diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl"); then
    printf 'Native Mastra system HTTP diverged from the shipped original\n' >&2
    return 1
  fi
  if ! diff -u <(jq -cS . "$LAB/original-mutations.jsonl") <(jq -cS . "$LAB/native-mutations.jsonl"); then
    printf 'Native Mastra schedules mutations diverged from the shipped original\n' >&2
    return 1
  fi
  fi
  cat "$LAB/original.jsonl" "$LAB/original-mutations.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-mastra-api-schedules-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-schedules-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP_SOURCE=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  fake_provider_server=$("$ROOT/build-fake-provider.sh")
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP_SOURCE"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
  done
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
  done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/snapshots" "$LAB/shipped"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --ro-bind / / --bind "$LAB" "$LAB" \
    --ro-bind "$APP_SOURCE" "$LAB/shipped" --bind "$LAB/mastra" "$LAB/shipped/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$LAB/shipped" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    --setenv FAKE_PROVIDER_SERVER "$fake_provider_server" \
    --setenv ORIGINAL_ONLY "${ORIGINAL_ONLY:-no}" \
    /bin/bash "$ROOT/run-factory-mastra-api-schedules-http-oracle.sh" --inner
  # The lab's original run wrote its package manifest into the bound $LAB/mastra.
  cp "$ROOT/factory-mastra-api-schema.json" "$LAB/snapshots/factory-mastra-api-schema.json"
  cp "$ROOT/factory-mastra-packages.json" "$LAB/snapshots/factory-mastra-packages.json"
  diff -u "$ROOT/factory-mastra-api-schema.json" "$LAB/snapshots/factory-mastra-api-schema.json"
  diff -u "$ROOT/factory-mastra-packages.json" "$LAB/snapshots/factory-mastra-packages.json"
  jq -e --slurpfile packages "$ROOT/factory-mastra-packages.json" '.packages == $packages[0]' \
    "$ROOT/factory-mastra-packages-response.json" >/dev/null
fi
