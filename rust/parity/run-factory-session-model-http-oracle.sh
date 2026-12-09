#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  psql() {
    command psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} "$@"
  }
  seed_provider_and_thread() {
    local status
    status=$(curl -sS --max-time 10 -X PUT -H 'Content-Type: application/json' \
      --data-binary '{"key":"parity-session-model-fake-key"}' \
      -o "$LAB/credential-seed.body" -w '%{http_code}' \
      http://127.0.0.1:4127/web/config/providers/openai/key)
    [[ $status == 200 ]] || { cat "$LAB/credential-seed.body" >&2; printf 'Credential seed returned HTTP %s\n' "$status" >&2; return 1; }
    psql -v ON_ERROR_STOP=1 -c "
      INSERT INTO mastra_threads (id, \"resourceId\", title, metadata, \"createdAt\", \"updatedAt\")
      VALUES ('thread', 'local', 'Session model oracle fixture', '{\"preserve\":\"before\"}',
              '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00')
      ON CONFLICT (id) DO UPDATE SET metadata = EXCLUDED.metadata"
    pg_dump -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --no-owner --no-privileges \
      --format=custom --table=public.model_provider_credentials --table=public.mastra_threads \
      ${SCARLETT_PARITY_DB:-scarlett_rust_parity} >"$LAB/seed.dump"
  }
  snapshot_rows() {
    local output=$1 table exists rows
    : >"$output"
    for table in model_provider_credentials mastra_threads user_default_models; do
      exists=$(psql -Atc "SELECT to_regclass('public.$table') IS NOT NULL")
      case $table in
        model_provider_credentials)
          rows='[]'
          [[ $exists != t ]] || rows=$(psql -Atc "SELECT COALESCE(jsonb_agg(jsonb_build_object('id', id, 'org_id', org_id, 'user_id', user_id, 'provider', provider, 'type', type, 'data', data, 'refresh_failed_at', refresh_failed_at) ORDER BY id), '[]'::jsonb) FROM model_provider_credentials")
          ;;
        mastra_threads)
          rows='[]'
          [[ $exists != t ]] || rows=$(psql -Atc "SELECT COALESCE(jsonb_agg(jsonb_build_object('id', id, 'resourceId', \"resourceId\", 'title', title, 'metadata', metadata) ORDER BY id), '[]'::jsonb) FROM mastra_threads")
          ;;
        user_default_models)
          rows='[]'
          [[ $exists != t ]] || rows=$(psql -Atc "SELECT COALESCE(jsonb_agg(jsonb_build_object('org_id', org_id, 'user_id', user_id, 'model_id', model_id, 'thinking_level', thinking_level, 'model_packs', model_packs, 'default_model_pack_id', default_model_pack_id) ORDER BY org_id, user_id), '[]'::jsonb) FROM user_default_models")
          ;;
      esac
      jq -nc --arg table "$table" --argjson rows "$rows" '{table:$table,rows:$rows}' >>"$output"
    done
  }
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == native && -f $LAB/seed.dump ]]; then
      pg_restore -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --no-owner --no-privileges \
        --dbname=${SCARLETT_PARITY_DB:-scarlett_rust_parity} "$LAB/seed.dump"
    fi
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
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
      jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {name:$name,status:$status,body:(if $body == "" then null else ($body|fromjson) end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
    done <"$ROOT/factory-session-model-inputs.jsonl"
  }
  for kind in original native; do
    dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    start_app "$kind"
    if [[ $kind == original ]]; then seed_provider_and_thread; fi
    replay >"$LAB/$kind.jsonl"
    snapshot_rows "$LAB/$kind.rows.jsonl"
    stop_app
  done
  if ! diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl"); then
    printf 'Native session model HTTP diverged from the shipped original\n' >&2
    return 1
  fi
  if ! diff -u <(jq -cS . "$LAB/original.rows.jsonl") <(jq -cS . "$LAB/native.rows.jsonl"); then
    printf 'Native session model database rows diverged from the shipped original\n' >&2
    return 1
  fi
  cat "$LAB/original.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-session-model-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-session-model-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
  done
  for tool in bwrap initdb pg_ctl createdb dropdb psql pg_dump pg_restore curl jq npm node; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
  done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    /bin/bash "$ROOT/run-factory-session-model-http-oracle.sh" --inner
fi
