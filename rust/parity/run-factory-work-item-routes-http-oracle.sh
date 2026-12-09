#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT

  start_original() {
    local log="$LAB/original.log" deadline=$((SECONDS + 60))
    setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
      DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=work-item-routes-parity-only PORT=4127 HOST=127.0.0.1 \
      MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    printf 'Shipped Factory server was not ready.\n' >&2
    return 1
  }
  stop_original() {
    [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z $server ]] || wait "$server" 2>/dev/null || true
    server=''
  }

  start_original
  psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -Xq -v ON_ERROR_STOP=1 -c \
    "INSERT INTO factory_projects (id,org_id,created_by,name,model_scope,created_at,updated_at) VALUES ('a1000000-0000-4000-8000-000000000001','local','local','work-item route oracle','org',statement_timestamp(),statement_timestamp()) ON CONFLICT (id) DO NOTHING"
  stop_original

  local native_wrapper="$LAB/native-only"
  printf '#!/bin/bash\nexport PATH=/nonexistent DATABASE_URL=postgres://factory:factory@127.0.0.1:%s/${SCARLETT_PARITY_DB:-scarlett_rust_parity} SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$SCARLETT_PARITY_PG_PORT" "$BINARY" > "$native_wrapper"
  chmod 700 "$native_wrapper"
  "$RECORDER" app record "$LAB/recording" --name work-item-mutation-refusals --http --port 4127 --no-traps \
    --inputs "$ROOT/work-item-routes-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 \
    -- env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
      DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=work-item-routes-parity-only PORT=4127 HOST=127.0.0.1 \
      MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev
  "$RECORDER" app replay "$LAB/recording" --build "$native_wrapper" --json > "$LAB/replay.json" || {
    jq . "$LAB/replay.json"
    return 1
  }
  jq -e --argjson count "$(wc -l < "$ROOT/work-item-routes-inputs.jsonl")" \
    '.total == $count and .passed == .total and .fallback.names == []' "$LAB/replay.json"
  printf 'Work-item mutation route refusal oracle matched.\n'
  env DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
    SCARLETT_PARITY_DISPOSABLE_DB=yes \
    "$ROOT/replay-factory-work-item-legacy-delete.sh" "$APP" "$BINARY"
  env DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
    SCARLETT_PARITY_DISPOSABLE_DB=yes \
    "$ROOT/replay-factory-work-item-create.sh" "$APP" "$RECORDER" "$BINARY"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} RECORDER=${RECORDER:?} run_inner
else
  app=${1:?usage: run-factory-work-item-routes-http-oracle.sh SHIPPED_FACTORY_APP NATIVE_DEV_BINARY}
  binary=${2:?usage: run-factory-work-item-routes-http-oracle.sh SHIPPED_FACTORY_APP NATIVE_DEV_BINARY}
  APP=$(realpath -e -- "$app") BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  RECORDER=${RECORDER:-$(command -v rust-anything)}
  [[ -x $BINARY ]] || { printf 'Native binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }; done
  for tool in bwrap initdb pg_ctl createdb psql curl jq npm node; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/recording"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv TMPDIR "$LAB" \
    --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    --setenv RECORDER "$RECORDER" /bin/bash "$ROOT/run-factory-work-item-routes-http-oracle.sh" --inner
fi
