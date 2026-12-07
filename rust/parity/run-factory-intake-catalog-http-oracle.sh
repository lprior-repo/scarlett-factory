#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local database_url=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  local encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  local server=''
  local inputs="$LAB/intake-inputs.jsonl"
  local baseline="$LAB/intake-baseline.dump"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  start_original() {
    local log="$LAB/$1.log" deadline=$((SECONDS + 60))
    env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
      GITHUB_ACCESS_TOKEN=offline-oracle-token DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only \
      PORT=4129 HOST=127.0.0.1 setsid env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4129/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start_native() {
    local log="$LAB/$1.log" deadline=$((SECONDS + 30))
    setsid env -i PATH=/nonexistent HOME="$LAB/home" \
      DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
      SCARLETT_PARITY_SOURCE_CONTROL=github SCARLETT_PARITY_INTAKE_FAKE_PROVIDER=yes \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" PORT=4129 \
      "$PROBE" >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4129/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .1
    done
    cat "$log" >&2
    return 1
  }
  stop_app() {
    kill -TERM -- -"$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=''
  }
  replay() {
    local stage=$1 line name method path body header status
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      if jq -e 'has("rawBody")' >/dev/null <<<"$line"; then
        body=$(jq -r '.rawBody' <<<"$line")
      else
        body=$(jq -c '.body // empty' <<<"$line")
      fi
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4129$path")
      jq -nc --arg stage "$stage" --arg name "$name" --argjson status "$status" \
        --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {stage:$stage,name:$name,status:$status,
         body:(if $body == "" then null else ($body | fromjson) end),
         headers:($headers | split("\n") | map(sub("\r$"; "") | select(test("^[^:]+:"))
           | capture("^(?<key>[^:]+): *(?<value>.*)$") | .key |= ascii_downcase
           | select(.key == "content-type" or .key == "vary" or (.key | startswith("access-control-")))) | from_entries)}'
    done <"$inputs"
  }

  printf '%s\n' \
    '{"name":"config-read-no-origin","method":"GET","path":"/web/intake/config"}' \
    '{"name":"config-put-empty","method":"PUT","path":"/web/intake/config","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{}}' \
    '{"name":"config-put-disabled-unknown","method":"PUT","path":"/web/intake/config","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{"not-installed":{"enabled":false,"sourceIds":null}}}' \
    '{"name":"config-put-enabled-unknown","method":"PUT","path":"/web/intake/config","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{"not-installed":{"enabled":true,"sourceIds":null}}}' \
    '{"name":"config-put-malformed","method":"PUT","path":"/web/intake/config","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"rawBody":"not-json"}' \
    '{"name":"bindings-read","method":"GET","path":"/web/intake/bindings"}' \
    '{"name":"binding-put-invalid-json-shape","method":"PUT","path":"/web/intake/bindings","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{"integrationId":"linear"}}' \
    '{"name":"binding-put-unknown-integration","method":"PUT","path":"/web/intake/bindings","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{"integrationId":"linear","sourceId":"source","factoryProjectId":"project","labels":null}}' \
    '{"name":"binding-delete-unknown-integration","method":"DELETE","path":"/web/intake/bindings?integrationId=linear&sourceId=source&factoryProjectId=project","headers":{"Origin":"http://localhost:4173"}}' \
    '{"name":"labels-get","method":"GET","path":"/web/intake/label-routes"}' \
    '{"name":"labels-put","method":"PUT","path":"/web/intake/label-routes","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{}}' \
    '{"name":"sources-read","method":"GET","path":"/web/intake/sources"}' \
    '{"name":"sources-filtered-empty","method":"GET","path":"/web/intake/sources?integrationId=not-installed"}' \
    '{"name":"items-read-no-cursor","method":"GET","path":"/web/intake/items"}' \
    '{"name":"items-read-invalid-cursor","method":"GET","path":"/web/intake/items?cursor=not-base64-json"}' \
    '{"name":"config-read-foreign-origin","method":"GET","path":"/web/intake/config","headers":{"Origin":"https://example.com"}}' \
    '{"name":"bindings-read-foreign-origin","method":"GET","path":"/web/intake/bindings","headers":{"Origin":"https://example.com"}}' \
    '{"name":"sources-read-foreign-origin","method":"GET","path":"/web/intake/sources","headers":{"Origin":"https://example.com"}}' \
    '{"name":"items-read-foreign-origin","method":"GET","path":"/web/intake/items?cursor=not-base64-json","headers":{"Origin":"https://example.com"}}' \
    '{"name":"labels-get-foreign-origin","method":"GET","path":"/web/intake/label-routes","headers":{"Origin":"https://example.com"}}' \
    '{"name":"labels-put-foreign-origin","method":"PUT","path":"/web/intake/label-routes","headers":{"Origin":"https://example.com","Content-Type":"application/json"},"body":{}}' \
    >"$inputs"

  start_original original
  curl -fsS --max-time 10 http://127.0.0.1:4129/web/intake/config >/dev/null
  pg_dump -h 127.0.0.1 -p 54339 -U factory -Fc -f "$baseline" scarlett_rust_parity
  replay original >"$LAB/original.jsonl"
  stop_app
  dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  pg_restore -h 127.0.0.1 -p 54339 -U factory --no-owner --no-privileges -d scarlett_rust_parity "$baseline"
  start_native native
  replay native >"$LAB/native.jsonl"
  stop_app
  if ! diff -u <(jq -cS 'del(.stage)' "$LAB/original.jsonl") <(jq -cS 'del(.stage)' "$LAB/native.jsonl") >&2; then
    printf 'Native intake HTTP diverged from the shipped Factory original\n' >&2
    return 1
  fi
  cat "$LAB/original.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} LAB=${LAB:?} PROBE=${PROBE:?} run_inner
else
  app=${1:?usage: run-factory-intake-catalog-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  probe=${2:?usage: run-factory-intake-catalog-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app")
  PROBE=$(realpath -e -- "$probe")
  [[ -x $PROBE ]] || { echo "Rust binary is not executable: $PROBE" >&2; exit 2; }
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { echo "Refusing runtime env file: $file" >&2; exit 2; }
  done
  for tool in bwrap initdb pg_ctl createdb dropdb pg_dump pg_restore psql curl jq npm node; do
    command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
  done
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-oracle.XXXXXX")
  printf 'Oracle scratch: %s\n' "$LAB" >&2
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/home/gh"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
    --ro-bind / / --bind "$LAB" "$LAB" --bind "$LAB/mastra" "$APP/.mastra" \
    --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv PROBE "$PROBE" --setenv LAB "$LAB" \
    --setenv ROOT "$ROOT" /bin/bash "$ROOT/run-factory-intake-catalog-http-oracle.sh" --inner
fi
