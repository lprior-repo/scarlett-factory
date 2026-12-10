#!/usr/bin/env bash
set -euo pipefail

PG_PORT=${SCARLETT_PARITY_PG_PORT:-54339}
APP_PORT=${SCARLETT_PARITY_APP_PORT:-4127}

run_inner() {
  local database_url=postgres://factory@127.0.0.1:$PG_PORT/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  SERVER_PID=''
  local encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $PG_PORT -k $PGSOCK" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  cleanup() {
    if [[ -n $SERVER_PID ]]; then kill -TERM -- -"$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; fi
    dropdb -h 127.0.0.1 -p $PG_PORT -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} >/dev/null 2>&1 || true
    pg_ctl -D "$LAB/pgdata" -m immediate stop >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p $PG_PORT -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}


  start_app() {
    local log="$LAB/$1.app.log" deadline=$((SECONDS + 60))
    env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$PG_PORT PGUSER=factory \
      DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only \
      PORT=$APP_PORT HOST=127.0.0.1 setsid env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    SERVER_PID=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:$APP_PORT/health >/dev/null 2>&1; then return; fi
      kill -0 "$SERVER_PID" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start_native() {
    local log="$LAB/$1.app.log" deadline=$((SECONDS + 30))
    setsid env -i PATH=/nonexistent HOME="$LAB/home" \
      DATABASE_URL=postgres://factory:factory@127.0.0.1:$PG_PORT/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" PORT=$APP_PORT \
      MASTRACODE_UI_DIST="$DIOXUS_UI_DIST" "$PROBE" >"$log" 2>&1 &
    SERVER_PID=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:$APP_PORT/health >/dev/null 2>&1; then return; fi
      kill -0 "$SERVER_PID" || { cat "$log" >&2; return 1; }
      sleep .1
    done
    cat "$log" >&2
    return 1
  }
  stop_server() { kill -TERM -- -"$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; SERVER_PID=''; }

  capture() {
    local label=$1 method=$2 path=$3 mode=${4:-}
    local raw="$LAB/$label.raw" body="$LAB/$label.body"
    local -a args=(--path-as-is -sS --max-time 10 -H "Host: 127.0.0.1:$APP_PORT" -H 'Origin: http://localhost:3000')
    if [[ $method == HEAD ]]; then args+=(--head); else args+=(-X "$method"); fi
    case $mode in
      preflight) args+=(-H 'Access-Control-Request-Method: GET' -H 'Access-Control-Request-Headers: Authorization,Content-Type') ;;
      spa-html|html-no-spa) args+=(-H 'Accept: text/html') ;;
      spa-json|welcome-json) args+=(-H 'Accept: application/json') ;;
      spa-json-zero) args+=(-H 'Accept: application/json;q=0') ;;
      spa-json-half) args+=(-H 'Accept: application/json;q=0.5') ;;
    esac
    local status
    status=$(curl "${args[@]}" -D "$raw" -o "$body" -w '%{http_code}' "http://127.0.0.1:$APP_PORT$path")
    {
      printf '%s\n' "$status"
      awk -v mode="$mode" 'BEGIN { IGNORECASE = 1 } /^[^:]+:/ {
        name = tolower($1)
        sub(/:$/, "", name)
        if (name != "date" && name != "server" && name != "connection" && name != "keep-alive" && name != "transfer-encoding" && !(mode ~ /^spa/ && name == "content-length")) {
          value = substr($0, index($0, ":") + 1)
          sub(/^[ \t]+/, "", value)
          sub(/\r$/, "", value)
          print name ":" value
        }
      }' "$raw" | sort
      if [[ $mode == spa* || $method == HEAD ]]; then
        printf 'body-sha256 intentionally-different-ui-bundle\n'
      else
        printf 'body-sha256 '
        sha256sum "$body" | cut -d' ' -f1
      fi
    } >"$LAB/$label.record"
  }
  run_cases() {
    local suffix=$1
    capture "knowledge-tree-$suffix" GET /web/factory/projects/00000000-0000-4000-8000-000000000001/knowledge/tree spa
    capture "knowledge-page-$suffix" GET /web/factory/projects/00000000-0000-4000-8000-000000000001/knowledge/pages/unknown spa
    capture "knowledge-search-$suffix" GET /web/factory/projects/00000000-0000-4000-8000-000000000001/knowledge/search spa
    capture "knowledge-activity-$suffix" GET /web/factory/projects/00000000-0000-4000-8000-000000000001/knowledge/activity spa
    capture "root-$suffix" GET / spa
    capture "random-$suffix" GET /__route-registry-absent__
    capture "api-unknown-$suffix" GET /api/__route-registry-absent__
    capture "api-html-$suffix" GET /api/__route-registry-absent__ html-no-spa
    capture "web-unknown-$suffix" GET /web/__route-registry-absent__ spa
    capture "web-json-$suffix" GET /web/__route-registry-absent__ spa-json
    capture "web-html-$suffix" GET /web/__route-registry-absent__ spa-html
    capture "web-json-zero-$suffix" GET /web/__route-registry-absent__ spa-json-zero
    capture "web-json-half-$suffix" GET /web/__route-registry-absent__ spa-json-half
    capture "auth-unknown-$suffix" GET /auth/__route-registry-absent__ spa
    capture "connect-unknown-$suffix" GET /connect/__route-registry-absent__ spa
    capture "health-unknown-$suffix" GET /health/__route-registry-absent__ spa
    capture "accept-html-$suffix" GET /accept-test-missing spa-html
    capture "accept-json-$suffix" GET /accept-test-missing welcome-json
    capture "dot-js-$suffix" GET /__route-registry-absent__.js
    capture "dot-js-html-$suffix" GET /__route-registry-absent__.js spa-html
    capture "openapi-$suffix" GET /openapi.json
    capture "swagger-$suffix" GET /swagger-ui/__route-registry-absent__
    capture "html-extension-$suffix" GET /__route-registry-absent__.html spa
    capture "method-mismatch-$suffix" DELETE /health
    capture "unknown-delete-$suffix" DELETE /__route-registry-absent__
    capture "unknown-post-$suffix" POST /__route-registry-absent__
    capture "unknown-head-$suffix" HEAD /__route-registry-absent__
    capture "trailing-slash-$suffix" GET /web/__route-registry-absent__/ spa
    # Hono's strict router treats a trailing slash as a different path, even for registered API routes.
    capture "api-workflows-$suffix" GET /api/workflows
    capture "api-workflows-slash-$suffix" GET /api/workflows/
    capture "api-vector-indexes-$suffix" GET /api/vector/factory-vectors/indexes
    capture "api-vector-indexes-slash-$suffix" GET /api/vector/factory-vectors/indexes/
    capture "api-agent-builder-$suffix" GET /api/agent-builder/x
    capture "api-agent-builder-slash-$suffix" GET /api/agent-builder/x/
    capture "web-root-slash-$suffix" GET /web/ spa
    capture "web-root-$suffix" GET /web spa
    capture "api-boards-$suffix" GET /api/boards
    capture "api-boards-slash-$suffix" GET /api/boards/
    capture "encoded-$suffix" GET /%5F%5Froute-registry-absent%5F%5F spa
    capture "options-$suffix" OPTIONS /__route-registry-absent__ preflight
  }

  start_app original
  run_cases original
  stop_server
  start_native native
  run_cases native
  stop_server
  for name in knowledge-tree knowledge-page knowledge-search knowledge-activity random root api-unknown api-html web-unknown web-html web-json web-json-zero web-json-half auth-unknown connect-unknown health-unknown accept-html accept-json dot-js dot-js-html openapi swagger html-extension method-mismatch unknown-delete unknown-post unknown-head trailing-slash api-workflows api-workflows-slash api-vector-indexes api-vector-indexes-slash api-agent-builder api-agent-builder-slash web-root web-root-slash api-boards api-boards-slash encoded options; do
    diff -u "$LAB/$name-original.record" "$LAB/$name-native.record"
    case $name in
      knowledge-tree|knowledge-page|knowledge-search|knowledge-activity|root|web-unknown|web-html|web-json-zero|auth-unknown|connect-unknown|health-unknown|accept-html|dot-js-html|html-extension|unknown-head|trailing-slash|web-root|web-root-slash|encoded) ;;
      *) cmp "$LAB/$name-original.body" "$LAB/$name-native.body" ;;
    esac
    printf 'PASS %s\n' "$name"
  done
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} LAB=${LAB:?} ROOT=${ROOT:?} PROBE=${PROBE:?} DIOXUS_UI_DIST=${DIOXUS_UI_DIST:?} run_inner
else
  app=${1:?usage: run-factory-unknown-route-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY DIOXUS_PUBLIC_DIR}
  probe=${2:?usage: run-factory-unknown-route-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY DIOXUS_PUBLIC_DIR}
  ui_dist=${3:?usage: run-factory-unknown-route-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY DIOXUS_PUBLIC_DIR}
  APP=$(realpath -e -- "$app")
  PROBE=$(realpath -e -- "$probe")
  DIOXUS_UI_DIST=$(realpath -e -- "$ui_dist")
  [[ -f $DIOXUS_UI_DIST/index.html ]] || { echo "Dioxus index.html missing: $DIOXUS_UI_DIST/index.html" >&2; exit 2; }
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { echo "Refusing runtime env file: $file" >&2; exit 2; }
  done
  for tool in bwrap initdb pg_ctl createdb dropdb curl npm node sha256sum; do
    command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
  done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  chmod 700 "$LAB"
  trap 'rm -rf "$LAB"' EXIT
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/app"
  cp -as -- "$APP/." "$LAB/app/"
  APP="$LAB/app"
  [[ ! -L $APP/.mastra ]] || unlink "$APP/.mastra"
  mkdir -p "$APP/.mastra" "$APP/src/mastra/public"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
    --ro-bind / / --bind "$LAB" "$LAB" \
    --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv LAB "$LAB" --setenv ROOT "$ROOT" --setenv PROBE "$PROBE" \
  # Postgres rejects Unix socket paths over 107 bytes, so the socket dir stays short.
  PGSOCK=$(mktemp -d "${TMPDIR:-/tmp}/pgs.XXXXXX")
  chmod 700 "$PGSOCK"
  trap 'rm -rf "$LAB" "$PGSOCK"' EXIT
  mkdir -p "$LAB/home" "$LAB/mastra"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" \
    --ro-bind / / --bind "$ROOT" "$ROOT" --bind "$LAB" "$LAB" --bind "$PGSOCK" "$PGSOCK" --bind "$LAB/mastra" "$APP/.mastra" \
    --proc /proc --dev /dev --setenv PATH "$PATH" --setenv PG_PORT "$PG_PORT" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv LAB "$LAB" --setenv PGSOCK "$PGSOCK" --setenv ROOT "$ROOT" --setenv PROBE "$PROBE" \
    --setenv DIOXUS_UI_DIST "$DIOXUS_UI_DIST" \
    /bin/bash "$ROOT/run-factory-unknown-route-http-oracle.sh" --inner
fi
