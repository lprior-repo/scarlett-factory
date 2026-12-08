#!/usr/bin/env bash
# Live session-state HTTP oracle: a turn in flight (T1, held by the fake provider's delayMs) is observed
# through GET /sessions/:id, a same-resource and a foreign-resource create race it, a missing session is
# read, the turn is awaited, and the app is restarted to read the first stored step.
#
# usage: run-factory-session-state-live-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY
# Runs inside a private bwrap lab with its own Postgres cluster; the original and native runs each start
# from an empty database and a fresh fake provider, and their normalized records must match.
set -euo pipefail

run_inner() {
  local server='' fake='' db=${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z ${fake:-} ]] || kill -TERM -- -"$fake" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  psql() { command psql -X -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d "$db" "$@"; }

  start_fake() {
    local deadline=$((SECONDS + 15))
    : >"$LAB/$kind.provider.jsonl"
    setsid env -i PATH="$PATH" HOME="$LAB/home" FAKE_PROVIDER_PORT=4131 \
      FAKE_PROVIDER_SCRIPT="$ROOT/factory-session-state-live-provider-script.json" \
      FAKE_PROVIDER_LOG="$LAB/$kind.provider.jsonl" "$FAKE_PROVIDER_SERVER" >"$LAB/$kind.provider.log" 2>&1 &
    fake=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4131/health >/dev/null 2>&1 && return
      kill -0 "$fake" || { cat "$LAB/$kind.provider.log" >&2; return 1; }
      sleep .1
    done
    printf 'Fake provider was not ready\n' >&2
    return 1
  }
  stop_fake() { kill -TERM -- -"$fake" 2>/dev/null || true; wait "$fake" 2>/dev/null || true; fake=''; }

  # Starts the app on the current database. Only the initial start restores the seed; restarts keep state.
  start_app() {
    local log="$LAB/$kind.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
        DATABASE_URL="postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT}/$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only OPENAI_BASE_URL=http://127.0.0.1:4131/v1 \
        OPENAI_API_KEY=oracle PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL="postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT}/$db" \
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
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }

  seed_provider() {
    local status
    status=$(curl -sS --max-time 10 -X PUT -H 'Content-Type: application/json' \
      --data-binary '{"key":"parity-session-state-live-fake-key"}' \
      -o "$LAB/credential-seed.body" -w '%{http_code}' \
      http://127.0.0.1:4127/web/config/providers/openai/key)
    [[ $status == 200 ]] || { cat "$LAB/credential-seed.body" >&2; printf 'Credential seed returned HTTP %s\n' "$status" >&2; return 1; }
    pg_dump -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --no-owner --no-privileges \
      --format=custom --table=public.model_provider_credentials "$db" >"$LAB/seed.dump"
  }

  # One request as a normalized record on stdout. Raw body and headers land in "$prefix.body" / "$prefix.headers".
  do_request() {
    local line=$1 prefix=$2 name method path body status header
    name=$(jq -r '.name' <<<"$line")
    method=$(jq -r '.method' <<<"$line")
    path=$(jq -r '.path' <<<"$line")
    body=$(jq -r '.body // empty' <<<"$line")
    local -a args=(-sS --max-time 30 -X "$method" -D "$prefix.headers" -o "$prefix.body" -w '%{http_code}')
    while IFS= read -r -d '' header; do args+=(-H "$header"); done \
      < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
    [[ -z $body ]] || args+=(--data-binary "$body")
    status=$(curl "${args[@]}" "http://127.0.0.1:4127$path") || status=0
    jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$prefix.headers" --rawfile body "$prefix.body" '
      {name:$name,status:$status,
       body:(if $body == "" then null else ($body|fromjson? // $body) end),
       headers:($headers|split("\n")|map(sub("\r$";""))|map(select(test("^[^:]+:")))
         |map(capture("^(?<key>[^:]+): *(?<value>.*)$")|{key:(.key|ascii_downcase),value}) |map(select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))
         |from_entries)}'
  }

  replay() {
    local line action bg_pid='' bg_record="$LAB/bg.record"
    : >"$bg_record"
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      action=$(jq -r '.action // "request"' <<<"$line")
      case $action in
        request)
          do_request "$line" "$LAB/fg" >>"$LAB/$kind.jsonl" ;;
        background)
          do_request "$line" "$LAB/bg" >"$bg_record" &
          bg_pid=$! ;;
        sleep)
          sleep "$(jq -r '.seconds' <<<"$line")" ;;
        await)
          wait "$bg_pid" 2>/dev/null || true
          bg_pid=''
          cat "$bg_record" >>"$LAB/$kind.jsonl" ;;
        restart)
          stop_app
          start_app ;;
        *)
          printf 'Unknown action: %s\n' "$action" >&2
          return 1 ;;
      esac
    done <"$ROOT/factory-session-state-live-inputs.jsonl"
  }

  snapshot_rows() {
    local output=$1 rows
    rows=$(psql -Atc "SELECT COALESCE(jsonb_agg(jsonb_build_object('id', id, 'resourceId', \"resourceId\", 'title', title, 'metadata', metadata) ORDER BY id), '[]'::jsonb) FROM mastra_threads" 2>/dev/null || printf '[]')
    jq -nc --argjson rows "${rows:-[]}" '{table:"mastra_threads",rows:$rows}' >"$output"
  }

  for kind in original native; do
    dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists "$db"
    createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory "$db"
    if [[ $kind == native ]]; then
      pg_restore -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --no-owner --no-privileges \
        --dbname="$db" "$LAB/seed.dump"
    fi
    start_fake
    start_app
    if [[ $kind == original ]]; then seed_provider; fi
    : >"$LAB/$kind.jsonl"
    replay
    snapshot_rows "$LAB/$kind.rows.jsonl"
    stop_app
    stop_fake
  done

  if ! diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl"); then
    printf 'Native live session state HTTP diverged from the shipped original\n' >&2
    return 1
  fi
  if ! diff -u <(jq -cS . "$LAB/original.rows.jsonl") <(jq -cS . "$LAB/native.rows.jsonl"); then
    printf 'Native live session database rows diverged from the shipped original\n' >&2
    return 1
  fi
  cat "$LAB/original.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} FAKE_PROVIDER_SERVER=${FAKE_PROVIDER_SERVER:?} \
    SCARLETT_PARITY_PG_PORT=${SCARLETT_PARITY_PG_PORT:?} run_inner
else
  app=${1:?usage: run-factory-session-state-live-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-session-state-live-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} == yes ]] || { printf 'Refusing without SCARLETT_PARITY_DISPOSABLE_DB=yes\n' >&2; exit 2; }
  [[ ${SCARLETT_PARITY_PG_PORT:-} =~ ^[0-9]+$ ]] || { printf 'Refusing without SCARLETT_PARITY_PG_PORT\n' >&2; exit 2; }
  APP_SOURCE=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  NM_SOURCE=${SCARLETT_NODE_MODULES:-/home/lewis/src/Scarlett/node_modules}
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  [[ -d $NM_SOURCE ]] || { printf 'Missing shipped app dependencies: %s\n' "$NM_SOURCE" >&2; exit 2; }
  FAKE_PROVIDER_SERVER=$("$ROOT/build-fake-provider.sh")
  for tool in bwrap initdb pg_ctl createdb dropdb psql pg_dump pg_restore curl jq npm node tar; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
  done
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-session-state-live.XXXXXX")
  chmod 700 "$LAB"
  trap 'rm -rf -- "$LAB"' EXIT
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/app" "$LAB/tmp"
  # Stage the app without runtime env files; the shipped tree is never written.
  tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
    --exclude=./target --exclude=./rust/target --exclude=./rust/app/target \
    -cf - -C "$APP_SOURCE" . | tar -xf - -C "$LAB/app"
  for file in "$LAB/app"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || rm -f -- "$file"; done
  mkdir -p "$LAB/app/.mastra"
  ln -s "$NM_SOURCE" "$LAB/app/node_modules"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  oracle_status=0
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" \
    --ro-bind / / --bind "$LAB" "$LAB" --bind "$LAB/mastra" "$LAB/app/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$LAB/app" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" \
    --setenv SCARLETT_PARITY_PG_PORT "$SCARLETT_PARITY_PG_PORT" \
    --setenv SCARLETT_PARITY_DB "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" \
    --setenv SCARLETT_PARITY_DISPOSABLE_DB yes \
    /bin/bash "$ROOT/run-factory-session-state-live-http-oracle.sh" --inner || oracle_status=$?
  KEEP=${SCARLETT_ORACLE_KEEP_DIR:-/tmp/factory-session-state-live-last}
  rm -rf -- "$KEEP"; mkdir -p "$KEEP"
  cp -- "$LAB"/*.jsonl "$LAB"/*.log "$KEEP"/ 2>/dev/null || true
  exit "$oracle_status"
fi
