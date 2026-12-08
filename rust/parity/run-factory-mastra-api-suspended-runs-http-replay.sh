#!/usr/bin/env bash
# Narrow original-vs-candidate HTTP replay for GET /api/agents/:agentId/suspended-runs, seeded through the
# same park mechanism as record-park-tool-approval-http-oracle.sh (the fake provider answers a request_access
# tool call, the run parks, and its runId/toolCallId come from the seed SSE).
#
# Runs the shipped Node/Mastra original and the native binary, each on a fresh private Postgres with the
# shared fake provider, then restarts the native binary on its own database and re-lists to prove the parked
# run persists across restart. Records use the oracle's shape (status, normalized body, content headers,
# workflow-snapshot rows, provider requests) and are diffed against the recorded oracle.
#
# Output: $SCARLETT_SUSPENDED_REPLAY_OUT (default: a fresh /tmp dir) receives original.jsonl, native.jsonl,
# native-restart.jsonl and diffs. Exit status is 0 only when all three compare equal.
#
# usage: run-factory-mastra-api-suspended-runs-http-replay.sh SHIPPED_FACTORY_APP NATIVE_BINARY
set -euo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
ORACLE_INPUTS=$ROOT/factory-mastra-api-suspended-runs-list-inputs.jsonl
ORACLE=$ROOT/factory-mastra-api-suspended-runs-list-http-oracle.recorded.jsonl
FAKE_PROVIDER_SERVER=$ROOT/fake-provider/target/release/fake-provider
NODE_BIN=${SCARLETT_REPLAY_NODE:-$HOME/.local/share/mise/installs/node/24.14.0/bin/node}
PG_PORT=${SCARLETT_PARITY_PG_PORT:-54329}
NM_SOURCE=${SCARLETT_NODE_MODULES:-/home/lewis/src/Scarlett/node_modules}

if [[ ${1:-} == --inner ]]; then
  # Runs inside bwrap --unshare-net: only loopback exists, so this run's Postgres and ports are private.
  DB=scarlett_rust_parity
  DB_URL=postgres://factory:factory@127.0.0.1:$PG_PORT/$DB
  server='' fake=''
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $PG_PORT -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z $fake ]] || kill -TERM -- -"$fake" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }

  : >"$LAB/provider.jsonl"
  setsid env -i PATH="$PATH" HOME="$LAB/home" FAKE_PROVIDER_PORT=4131 FAKE_PROVIDER_LOG="$LAB/provider.jsonl" \
    "$FAKE_PROVIDER_SERVER" >"$LAB/provider.log" 2>&1 &
  fake=$!
  for _ in $(seq 1 150); do
    curl -fsS --max-time 1 http://127.0.0.1:4131/health >/dev/null 2>&1 && break
    kill -0 "$fake" 2>/dev/null || { cat "$LAB/provider.log" >&2; exit 3; }
    sleep .1
  done

  start_app() {
    local kind=$1 log=$LAB/$1.log deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$LAB/bin:$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$PG_PORT PGUSER=factory \
        DATABASE_URL="$DB_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only OPENAI_BASE_URL=http://127.0.0.1:4131/v1 ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1 \
        OPENAI_API_KEY=oracle ANTHROPIC_API_KEY=oracle PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$LAB/app" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" DATABASE_URL="$DB_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only OPENAI_BASE_URL=http://127.0.0.1:4131/v1 ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1 \
        OPENAI_API_KEY=oracle ANTHROPIC_API_KEY=oracle PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return 0
      kill -0 "$server" 2>/dev/null || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    printf 'Server (%s) was not ready\n' "$kind" >&2
    return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }

  # Same normalization as record-park-tool-approval-http-oracle.sh.
  norm='def normalize_string: gsub("[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}";"<uuid>")
          | gsub("[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.+-]+Z?";"<timestamp>")
          | gsub("\"date\"[[:space:]]*:[[:space:]]*\"[^\"]*\"";"\"date\":\"<timestamp>\"")
          | gsub("\"(?<timeKey>createdAt|updatedAt|timestamp|startedAt|endedAt)\"[[:space:]]*:[[:space:]]*[0-9]+";"\"\(.timeKey)\":\"<timestamp>\"");
        def norm: if type == "string" then normalize_string elif type == "array" then map(norm) elif type == "object" then with_entries(if .key == "date" and (.value|type) == "string" then .value="<timestamp>" elif (.key|test("^(createdAt|updatedAt|timestamp|startedAt|endedAt)$")) and (.value|type) == "number" then .value="<timestamp>" else .value |= norm end) else . end;'

  db_rows() {
    psql -X -q -At -h 127.0.0.1 -p "$PG_PORT" -U factory -d "$DB" \
      -c 'select row_to_json(t)::text from mastra_workflow_snapshot t order by 1' |
      jq -Rsc "$norm"'[split("\n")[] | select(length > 0) | normalize_string | fromjson]'
  }

  # runId and toolCallId of the parked tool call, read from the seed SSE events.
  parked_ids() {
    local ids
    ids=$(grep '^data: ' "$LAB/body" | sed 's/^data: //' | jq -Rc 'fromjson?' | jq -sc '{
      runId: ([.. | objects | select(has("runId")) | .runId | select(type=="string")] | first),
      toolCallId: ([.. | objects | select(has("toolCallId")) | .toolCallId | select(type=="string")] | first)
    }') || return 1
    jq -e '.runId != null and .toolCallId != null' <<<"$ids" >/dev/null || return 1
    printf '%s' "$ids"
  }

  # Replays one input line; sets global `record` to the oracle-shaped normalized record.
  step() {
    local line=$1 scenario=$2 kind=$3 run_id=$4 tool_call_id=$5 name method path body status before after
    name=$(jq -r '.name' <<<"$line"); method=$(jq -r '.method' <<<"$line"); path=$(jq -r '.path' <<<"$line")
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
    before=$(wc -l <"$LAB/provider.jsonl")
    status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
    after=$(wc -l <"$LAB/provider.jsonl")
    db_rows >"$LAB/db.json"
    tail -n +$((before + 1)) "$LAB/provider.jsonl" | head -n $((after - before)) |
      jq -s -c '[.[] | {method,path,body,userAgent}]' >"$LAB/provider.step.json"
    record=$(jq -nc --arg name "$name" --arg scenario "$scenario" --arg step "$kind" --argjson status "$status" \
      --arg runId "$run_id" --arg toolCallId "$tool_call_id" \
      --slurpfile db "$LAB/db.json" --slurpfile provider "$LAB/provider.step.json" \
      --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" "$norm"'
      {name:$name,scenario:$scenario,step:$step,status:$status,
       body:(try ($body|fromjson|norm) catch ($body|normalize_string)),
       headers:($headers|split("\n")|map(sub("\r$";""))|map(select(test("^[^:]+:")))|map(capture("^(?<key>[^:]+): *(?<value>.*)$"))|map(.key|=ascii_downcase)|map(select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries),
       inputRunId:$runId,inputToolCallId:$toolCallId,db:$db[0],provider:$provider[0]}')
  }

  # Replays the whole input file against one server start; the seed parks the run that list steps read.
  # When $1 is "list", the seed step is skipped (the run is already on the database).
  replay() {
    local out=$1 only=$2 line scenario kind run_id='' tool_call_id=''
    : >"$out"
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      scenario=$(jq -r '.scenario' <<<"$line"); kind=$(jq -r '.step' <<<"$line")
      if [[ $kind == seed ]]; then
        [[ $only == list ]] && continue
        step "$line" "$scenario" seed '' ''
        printf '%s\n' "$record" >>"$out"
        local ids
        if ids=$(parked_ids); then
          run_id=$(jq -r .runId <<<"$ids"); tool_call_id=$(jq -r .toolCallId <<<"$ids")
        else
          printf 'DEBUG grep count: %s\n' "$(grep -c '^data: ' "$LAB/body" || true)" >&2
          printf 'DEBUG body head: %s\n' "$(head -c 400 "$LAB/body" | tr '\n' '|')" >&2
          printf 'Seed did not park for %s; list cases will show what the candidate has\n' "$scenario" >&2
          run_id=''; tool_call_id=''
        fi
      else
        step "$line" "$scenario" "$kind" "$run_id" "$tool_call_id"
        printf '%s\n' "$record" >>"$out"
      fi
    done < "$ORACLE_INPUTS"
  }

  for kind in original native; do
    dropdb -h 127.0.0.1 -p "$PG_PORT" -U factory --if-exists "$DB"
    createdb -h 127.0.0.1 -p "$PG_PORT" -U factory "$DB"
    start_app "$kind"
    replay "$LAB/$kind.jsonl" all
    stop_app
  done
  # Restart the native binary on its own database (no seed): the parked run must still list.
  start_app native
  replay "$LAB/native-restart.jsonl" list
  stop_app
  exit 0
fi

app=$(realpath -e -- "${1:?usage: $0 SHIPPED_FACTORY_APP NATIVE_BINARY}")
BINARY=$(realpath -e -- "${2:?usage: $0 SHIPPED_FACTORY_APP NATIVE_BINARY}")
[[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} == yes ]] || { printf 'Refusing without SCARLETT_PARITY_DISPOSABLE_DB=yes\n' >&2; exit 2; }
[[ ${PG_PORT} =~ ^[0-9]+$ ]] || { printf 'Refusing without a numeric SCARLETT_PARITY_PG_PORT\n' >&2; exit 2; }
[[ -x $BINARY ]] || { printf 'Native binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
[[ -x $FAKE_PROVIDER_SERVER ]] || { printf 'Fake provider is not built: %s\n' "$FAKE_PROVIDER_SERVER" >&2; exit 2; }
[[ -x $NODE_BIN ]] || { printf 'Node is missing: %s\n' "$NODE_BIN" >&2; exit 2; }
[[ -d $NM_SOURCE ]] || { printf 'Missing shipped app dependencies: %s\n' "$NM_SOURCE" >&2; exit 2; }
for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq setsid tar; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done

LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-suspended-replay.XXXXXX")
chmod 700 "$LAB"
trap 'rm -rf -- "$LAB"' EXIT
mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/app" "$LAB/bin"
for name in python python3 node npm pnpm yarn bun git rg fd fdfind curl wget docker make gcc g++ go rustc cargo; do
  if path=$(type -P "$name"); then printf '#!/bin/sh\nexec %s "$@"\n' "$(realpath -e -- "$path")" >"$LAB/bin/$name" && chmod 755 "$LAB/bin/$name"; fi
done
# Stage the shipped app without runtime env files (the guard refuses any .env* except .env.example).
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  --exclude=./target --exclude=./rust/target --exclude=./rust/app/target \
  -cf - -C "$app" . | tar -xf - -C "$LAB/app"
for file in "$LAB/app"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || rm -f -- "$file"; done
mkdir -p "$LAB/app/.mastra"
ln -s "$NM_SOURCE" "$LAB/app/node_modules"
initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null

status=0
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
  --proc /proc --dev /dev \
  --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv LAB "$LAB" --setenv PG_PORT "$PG_PORT" \
  --setenv ORACLE_INPUTS "$ORACLE_INPUTS" --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" \
  --setenv BINARY "$BINARY" --setenv SCARLETT_PARITY_DISPOSABLE_DB yes \
  /bin/bash "$0" --inner || status=$?

out=${SCARLETT_SUSPENDED_REPLAY_OUT:-$(mktemp -d /tmp/suspended-replay-results.XXXXXX)}
mkdir -p "$out"
cp -- "$LAB/original.jsonl" "$LAB/native.jsonl" "$LAB/native-restart.jsonl" "$out/" 2>/dev/null || status=${status:-1}
cp -- "$LAB/original.log" "$LAB/native.log" "$out/" 2>/dev/null || true

compare() {
  local label=$1 got=$2 want=$3 selector=$4
  if diff -u <(jq -cS "$selector" "$ORACLE") <(jq -cS . "$got") >"$out/$label.diff"; then
    printf '%-40s EQUAL (%s records)\n' "$label" "$(wc -l <"$got")"
  else
    printf '%-40s DIFFERS: see %s\n' "$label" "$out/$label.diff"; status=1
  fi
}
compare original-vs-oracle "$out/original.jsonl" "$ORACLE" '.'
compare native-vs-oracle "$out/native.jsonl" "$ORACLE" '.'
compare native-restart-list-vs-oracle "$out/native-restart.jsonl" "$ORACLE" 'select(.step == "list")'
printf 'results: %s\n' "$out"
exit "$status"
