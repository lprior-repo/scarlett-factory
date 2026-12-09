#!/usr/bin/env bash
set -euo pipefail
PG_PORT=${SCARLETT_PARITY_PG_PORT:-54339}
HTTP_PORT=${SCARLETT_PARITY_HTTP_PORT:-4127}

run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:${PG_PORT}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  local fake='' deadline=0
  local -a provider_env=()
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p ${PG_PORT} -k $SOCK" -l "$LAB/pg.log" start >/dev/null
  pg_ctl -D "$LAB/pgdata" status >/dev/null || { printf "oracle: own cluster at %s is not running; aborting\n" "$LAB/pgdata" >&2; exit 1; }
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z ${fake:-} ]] || kill -TERM -- -"$fake" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p ${PG_PORT} -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  if [[ ${PROVIDER_MODE:-} == fake ]]; then
    setsid env -i PATH="$PATH" HOME="$LAB/home" FAKE_PROVIDER_PORT=4131 FAKE_PROVIDER_LOG="$LAB/provider.jsonl" "$FAKE_PROVIDER_SERVER" >"$LAB/provider.log" 2>&1 &
    fake=$!
    provider_env=(OPENAI_BASE_URL=http://127.0.0.1:4131/v1 ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1)
    deadline=$((SECONDS + 15))
    until curl -fsS --max-time 1 http://127.0.0.1:4131/health >/dev/null 2>&1; do
      kill -0 "$fake" 2>/dev/null || { cat "$LAB/provider.log" >&2; printf 'Fake provider exited before ready\n' >&2; return 1; }
      (( SECONDS < deadline )) || { printf 'Fake provider was not ready\n' >&2; return 1; }
      sleep .1
    done
  fi
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=${PG_PORT} PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        "${provider_env[@]}" \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=${HTTP_PORT} HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${PG_PORT}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        "${provider_env[@]}" \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=${HTTP_PORT} \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:${HTTP_PORT}/health >/dev/null 2>&1; then return; fi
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
  seed_snapshot() {
    psql -h 127.0.0.1 -p ${PG_PORT} -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -Xq -v ON_ERROR_STOP=1 <<'SQL'
TRUNCATE mastra_workflow_snapshot;
INSERT INTO mastra_workflow_snapshot
  (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
VALUES
  ('code-agent-input-processor', 'oracle-seeded-run', NULL,
   '{"status":"success","timestamp":"2025-01-02T03:04:05.678Z","value":{},"context":{"input":{"seed":"oracle"}},"result":{"output":"done"},"activeStepsPath":[],"serializedStepGraph":[]}'::jsonb,
   '2025-01-02T03:04:05.678Z', '2025-01-02T03:04:05.678Z', '2025-01-02T03:04:05.678Z', '2025-01-02T03:04:05.678Z'),
  ('code-agent-input-processor', 'oracle-suspended-run', NULL,
   '{"status":"suspended","timestamp":"2025-01-02T03:04:05.678Z","value":{},"context":{"input":{"seed":"suspended"},"processor:task-state":{"status":"suspended","payload":{},"suspendPayload":{"reason":"oracle"},"startedAt":1735787045678}},"activePaths":[],"activeStepsPath":{"processor:task-state":[0]},"suspendedPaths":{"processor:task-state":[0]},"serializedStepGraph":[]}'::jsonb,
   '2025-01-02T03:04:05.678Z', '2025-01-02T03:04:05.678Z', '2025-01-02T03:04:05.678Z', '2025-01-02T03:04:05.678Z'),
  ('code-agent-input-processor', 'oracle-running-run', NULL,
   '{"status":"running","timestamp":"2025-01-02T03:04:05.678Z","value":{},"context":{"input":{"seed":"running"}},"activePaths":[],"activeStepsPath":{},"serializedStepGraph":[]}'::jsonb,
   '2025-01-02T03:04:05.678Z', '2025-01-02T03:04:05.678Z', '2025-01-02T03:04:05.678Z', '2025-01-02T03:04:05.678Z');
SQL
  }
  capture_snapshots() {
    psql -h 127.0.0.1 -p ${PG_PORT} -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -XAt -v ON_ERROR_STOP=1 \
      -c "SELECT COALESCE(jsonb_agg(jsonb_build_object('workflowName', workflow_name, 'runId', run_id, 'resourceId', \"resourceId\", 'snapshot', snapshot) ORDER BY workflow_name, run_id), '[]'::jsonb) FROM mastra_workflow_snapshot"
  }
  normalize_json() {
    # The only intentionally ignored values are generated workflow clock readings: startedAt, endedAt, resumedAt, and the run snapshot's timestamp (including per-step times).
    # Each is masked only where the key is present with a number or ISO-8601 string value, so a missing key or a type change still diffs. Stream records also carry a generated stepCallId.
    jq -cS '
      def norm:
        if type == "object" then
          with_entries(if (.key == "startedAt" or .key == "endedAt" or .key == "timestamp")
            then .value = "<generated-timestamp>"
            elif .key == "resumedAt" and (.value | type) == "number" then .value = "<generated-clock:number>"
            elif .key == "resumedAt" and (.value | type) == "string" and (.value | test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T")) then .value = "<generated-clock:iso-string>"
            elif .key == "stepCallId" then .value = "<generated-step-call-id>"
            else .value |= norm end)
        elif type == "array" then map(norm)
        elif type == "string" and contains("\u001e") then split("\u001e") | map(if . == "" then . else (try (fromjson | norm | tojson) catch .) end) | join("\u001e")
        else . end;
      if type == "object" and has("body") then .body |= norm else norm end
    ' "$1"
  }
  clip_partial() {
    # A stream cut off by --max-time stops at an arbitrary byte, so both sides are cut to their common length.
    # $3 selects the side: 0 original, 1 native.
    jq -cn --slurpfile o "$1" --slurpfile n "$2" --argjson side "$3" '
      range(0; $o|length) as $i
      | ($o[$i]) as $a | ($n[$i]) as $b
      | (if $a.partial and $b.partial and ($a.body|type) == "string" and ($b.body|type) == "string"
          then (([($a.body|length), ($b.body|length)] | min) as $m
            | [($a | .body = .body[0:$m]), ($b | .body = .body[0:$m])])
          else [$a, $b] end)
      | .[$side]'
  }

  replay() {
    local input=${1:-$ROOT/$INPUTS}
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      body=$(jq -r '.body // empty' <<<"$line")
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      local rc=0 partial=false
      status=$(curl "${args[@]}" "http://127.0.0.1:${HTTP_PORT}$path") || rc=$?
      case $rc in
        0) ;;
        28) partial=true ;; # --max-time expired: the stream never closed, so keep the bytes received
        *) printf 'curl failed for %s (exit %s)\n' "$name" "$rc" >&2; return 1 ;;
      esac
      jq -nc --arg name "$name" --arg status "${status:-0}" --argjson partial "$partial" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {name:$name,status:($status|tonumber),partial:$partial,body:(if $body == "" then null else (try ($body|fromjson) catch $body) end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
    done <"$input"
  }
  start_app original
  seed_snapshot
  replay >"$LAB/original.jsonl"
  stop_app
  capture_snapshots >"$LAB/original-db.json"
  if [[ -n ${ORACLE_RECORD_ONLY:-} ]]; then
    cat "$LAB/original.jsonl"
    return 0
  fi
  seed_snapshot
  start_app native
  replay >"$LAB/native.jsonl"
  stop_app
  capture_snapshots >"$LAB/native-db.json"
  local failed=0
  if ! diff -u <(normalize_json <(clip_partial "$LAB/original.jsonl" "$LAB/native.jsonl" 0)) <(normalize_json <(clip_partial "$LAB/original.jsonl" "$LAB/native.jsonl" 1)); then
    printf 'Native Mastra workflow HTTP diverged from the shipped original\n' >&2
    failed=1
  fi
  if ! diff -u <(normalize_json "$LAB/original-db.json") <(normalize_json "$LAB/native-db.json"); then
    printf 'Native Mastra workflow snapshots diverged from the shipped original\n' >&2
    failed=1
  fi
  (( failed == 0 )) || return 1
  printf 'Mastra workflow HTTP oracle passed (%s cases, including persisted snapshots).\n' "$(wc -l <"$LAB/original.jsonl" | tr -d ' ')"
}

if [[ ${1:-} == --inner ]]; then
  INPUTS=${INPUTS:?} APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} SOCK=${SOCK:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-mastra-api-workflows-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-workflows-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  INPUTS=${INPUTS:-factory-mastra-api-workflows-inputs.jsonl}
  APP=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
  done
  for tool in bwrap initdb pg_ctl createdb psql curl jq npm node; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
  done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-mastra-api-workflows.XXXXXX")
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/mastra" "$LAB/tmp"
  FAKE_PROVIDER_SERVER=''
  if [[ ${PROVIDER_MODE:-} == fake ]]; then
    FAKE_PROVIDER_SERVER=$(CARGO_TARGET_DIR="$LAB/fake-provider-target" "$ROOT/build-fake-provider.sh")
  fi
  SOCK="$LAB/sock"
  mkdir -p "$SOCK"
  trap 'rm -rf -- "$SOCK"' EXIT
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --ro-bind / / --bind "$LAB" "$LAB" --bind "$SOCK" "$SOCK" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv ORACLE_RECORD_ONLY "${ORACLE_RECORD_ONLY:-}" --setenv INPUTS "${INPUTS:-factory-mastra-api-workflows-inputs.jsonl}" \
    --setenv PG_PORT "$PG_PORT" --setenv HTTP_PORT "$HTTP_PORT" --setenv SCARLETT_PARITY_DB "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv SOCK "$SOCK" --setenv ROOT "$ROOT" \
    --setenv PROVIDER_MODE "${PROVIDER_MODE:-}" --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" \
    /bin/bash "$ROOT/run-factory-mastra-api-workflows-http-oracle.sh" --inner
fi
