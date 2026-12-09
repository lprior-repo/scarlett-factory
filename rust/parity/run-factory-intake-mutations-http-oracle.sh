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

  start_app() {
    local kind=$1 scenario=$2 log="$LAB/$1-$2.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      local gitlab_token=''
      [[ $scenario != gitlab ]] || gitlab_token=fake-offline-token
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only GITLAB_ACCESS_TOKEN="$gitlab_token" PORT=4127 HOST=127.0.0.1 \
        MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      local -a native_env=(PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127)
      [[ $scenario != gitlab ]] || native_env+=(SCARLETT_PARITY_SOURCE_CONTROL=gitlab)
      setsid env -i "${native_env[@]}" "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    printf 'Factory server was not ready (%s/%s)\n' "$kind" "$scenario" >&2
    return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }
  replay() {
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line"); method=$(jq -r '.method' <<<"$line"); path=$(jq -r '.path' <<<"$line"); body=$(jq -r '.body // empty' <<<"$line")
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {name:$name,status:$status,body:(if $body == "" then null else ($body|fromjson|if has("bindings") then .bindings |= map(.createdAt="<time>") else . end) end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
    done <"$ROOT/factory-intake-mutations-inputs.jsonl"
  }
  dump_rows() {
    psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -XqAt -v ON_ERROR_STOP=1 -c \
      "SELECT (jsonb_build_object('config',(SELECT COALESCE(jsonb_agg(jsonb_build_object('org_id',org_id,'config',config) ORDER BY org_id),'[]'::jsonb) FROM intake_org_settings),'bindings',(SELECT COALESCE(jsonb_agg(jsonb_build_object('org_id',org_id,'integration_id',integration_id,'source_id',source_id,'factory_project_id',factory_project_id,'labels',labels) ORDER BY org_id,integration_id,source_id,factory_project_id),'[]'::jsonb) FROM intake_source_subscriptions),'audit',(SELECT COALESCE(jsonb_agg(jsonb_build_object('action',action,'targets',targets,'metadata',metadata,'factory_project_id',factory_project_id) ORDER BY action,targets::text),'[]'::jsonb) FROM audit_events WHERE action LIKE 'factory.intake.%')))::text" >"$LAB/$kind-$scenario.rows.json"
  }
  for scenario in default gitlab; do
    for kind in original native; do
      dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
      createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
      if [[ $kind == original ]]; then
        start_app original "$scenario"
        curl -fsS --max-time 10 http://127.0.0.1:4127/web/factory/projects >/dev/null
      else
        start_app original "$scenario"
        curl -fsS --max-time 10 http://127.0.0.1:4127/web/factory/projects >/dev/null
        stop_app
      fi
      psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -Xq -v ON_ERROR_STOP=1 -c \
        "INSERT INTO factory_projects (id,org_id,created_by,name,model_scope,created_at,updated_at) VALUES ('00000000-0000-4000-8000-000000000099','local','local','intake oracle project','org',statement_timestamp(),statement_timestamp())"
      if [[ $kind == native ]]; then
        stop_app
        start_app native "$scenario"
      fi
      replay >"$LAB/$kind-$scenario.jsonl"
      dump_rows
      stop_app
    done
    diff -u <(jq -cS . "$LAB/original-$scenario.jsonl") <(jq -cS . "$LAB/native-$scenario.jsonl")
    diff -u <(jq -cS . "$LAB/original-$scenario.rows.json") <(jq -cS . "$LAB/native-$scenario.rows.json")
  done
  cat "$LAB/original-gitlab.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-intake-mutations-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-intake-mutations-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app"); BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }; done
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX"); chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    /bin/bash "$ROOT/run-factory-intake-mutations-http-oracle.sh" --inner
fi
