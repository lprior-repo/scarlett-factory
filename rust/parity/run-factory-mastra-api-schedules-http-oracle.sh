#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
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
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      table_state=null
      if [[ ${DUMP_SCHEDULE_TABLES:-no} == yes ]]; then
        table_state=$(psql -h 127.0.0.1 -p 54339 -U factory -d scarlett_rust_parity -Atc \
          "SELECT jsonb_build_object('schedules', COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM mastra_schedules AS s), '[]'::jsonb), 'triggers', COALESCE((SELECT jsonb_agg(to_jsonb(t) ORDER BY t.id) FROM mastra_schedule_triggers AS t), '[]'::jsonb))::text")
      fi
      jq -nc --arg name "$name" --argjson status "$status" --argjson table_state "$table_state" \
        --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {name:$name,status:$status,body:((if $body == "" then null else ($body|fromjson) end) | if ($name == "schedule-fixture-resume" or $name == "schedule-fixture-update" or $name == "schedule-fixture-read-after-update") then del(.updatedAt) else . end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}
        + (if $table_state == null then {} else {tables:(if ($name == "schedule-fixture-resume" or $name == "schedule-fixture-update" or $name == "schedule-fixture-read-after-update") then ($table_state | .schedules |= map(del(.updated_at))) else $table_state end)} end)'
    done <"$input"
  }
  for kind in original native; do
    dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    start_app "$kind"
    replay >"$LAB/$kind.jsonl"
    curl -fsS http://127.0.0.1:4127/api/schedules >/dev/null
    curl -fsS http://127.0.0.1:4127/api/schedules/schedule-fixture/triggers >/dev/null
    psql -h 127.0.0.1 -p 54339 -U factory -d scarlett_rust_parity -v ON_ERROR_STOP=1 \
      -f "$ROOT/factory-mastra-api-schedules-fixtures.sql" >/dev/null
    DUMP_SCHEDULE_TABLES=yes replay "$ROOT/factory-mastra-api-schedules-mutations-inputs.jsonl" \
      >"$LAB/$kind-mutations.jsonl"
    stop_app
  done
  if ! diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl"); then
    printf 'Native Mastra system HTTP diverged from the shipped original\n' >&2
    return 1
  fi
  if ! diff -u <(jq -cS . "$LAB/original-mutations.jsonl") <(jq -cS . "$LAB/native-mutations.jsonl"); then
    printf 'Native Mastra schedules mutations diverged from the shipped original\n' >&2
    return 1
  fi
  cat "$LAB/original.jsonl" "$LAB/original-mutations.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-mastra-api-schedules-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-schedules-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
  done
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
  done
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-mastra-schedules.XXXXXX")
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/snapshots"
  node "$ROOT/regen-factory-mastra-system-snapshots.mjs" "$APP" "$LAB/snapshots"
  diff -u "$ROOT/factory-mastra-api-schema.json" "$LAB/snapshots/factory-mastra-api-schema.json"
  diff -u "$ROOT/factory-mastra-packages.json" "$LAB/snapshots/factory-mastra-packages.json"
  jq -e --slurpfile packages "$ROOT/factory-mastra-packages.json" '.packages == $packages[0]' \
    "$ROOT/factory-mastra-packages-response.json" >/dev/null
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    /bin/bash "$ROOT/run-factory-mastra-api-schedules-http-oracle.sh" --inner
fi
