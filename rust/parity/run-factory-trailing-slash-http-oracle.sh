#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local database_url=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  SERVER_PID=''
  local encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    if [[ -n $SERVER_PID ]]; then kill -TERM -- -"$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; fi
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity >/dev/null 2>&1 || true
    pg_ctl -D "$LAB/pgdata" -m immediate stop >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity

  cd "$APP"
  local registry_mode=--check
  [[ ${REGENERATE:-no} == yes ]] && registry_mode=--write
  env -i PATH="$PATH" HOME="$LAB/home" APP="$APP" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
    DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
    FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only \
    PORT=4127 HOST=127.0.0.1 node "$ROOT/generate-factory-route-registry.mjs" "$registry_mode"

  start_app() {
    local log="$LAB/$1.app.log" deadline=$((SECONDS + 60))
    env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
      DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only \
      PORT=4127 HOST=127.0.0.1 setsid npm --prefix "$APP" run dev >"$log" 2>&1 &
    SERVER_PID=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$SERVER_PID" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start_native() {
    local log="$LAB/$1.app.log" deadline=$((SECONDS + 30))
    setsid env -i PATH=/nonexistent HOME="$LAB/home" \
      DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" PORT=4127 \
      MASTRACODE_UI_DIST="$DIOXUS_UI_DIST" "$PROBE" >"$log" 2>&1 &
    SERVER_PID=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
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
    local -a args=(--path-as-is -sS --max-time 10 -H 'Host: 127.0.0.1:4127' -H 'Origin: http://localhost:3000')
    if [[ $method == HEAD ]]; then args+=(--head); else args+=(-X "$method"); fi
    case $mode in
      preflight) args+=(-H 'Access-Control-Request-Method: GET' -H 'Access-Control-Request-Headers: Authorization,Content-Type') ;;
      spa-html|html-no-spa) args+=(-H 'Accept: text/html') ;;
      spa-json) args+=(-H 'Accept: application/json') ;;
    esac
    local status
    status=$(curl "${args[@]}" -D "$raw" -o "$body" -w '%{http_code}' "http://127.0.0.1:4127$path")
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

  # Test trailing slash behavior: Hono is strict, so /api/foo/ != /api/foo
  # Trailing slash on API routes should fall through to 404 text/plain
  # Web routes use SPA fallback regardless of trailing slash
  capture "workflows-no-slash-original" GET /api/workflows original
  capture "workflows-trailing-slash-original" GET /api/workflows/ original
  capture "vector-indexes-no-slash-original" GET /api/vector/factory-vectors/indexes original
  capture "vector-indexes-trailing-slash-original" GET /api/vector/factory-vectors/indexes/ original
  capture "agent-builder-no-slash-original" GET /api/agent-builder/x original
  capture "agent-builder-trailing-slash-original" GET /api/agent-builder/x/ original
  capture "api-boards-no-slash-original" GET /api/boards original
  capture "api-boards-trailing-slash-original" GET /api/boards/ original
  capture "web-root-original" GET /web spa-html original
  capture "web-root-trailing-slash-original" GET /web/ spa-html original
  capture "web-unknown-original" GET /web/__route-registry-absent__ spa-html original
  capture "web-unknown-trailing-slash-original" GET /web/__route-registry-absent__/ spa-html original

  stop_server

  start_native native
  capture "workflows-no-slash-native" GET /api/workflows native
  capture "workflows-trailing-slash-native" GET /api/workflows/ native
  capture "vector-indexes-no-slash-native" GET /api/vector/factory-vectors/indexes native
  capture "vector-indexes-trailing-slash-native" GET /api/vector/factory-vectors/indexes/ native
  capture "agent-builder-no-slash-native" GET /api/agent-builder/x native
  capture "agent-builder-trailing-slash-native" GET /api/agent-builder/x/ native
  capture "api-boards-no-slash-native" GET /api/boards native
  capture "api-boards-trailing-slash-native" GET /api/boards/ native
  capture "web-root-native" GET /web spa-html native
  capture "web-root-trailing-slash-native" GET /web/ spa-html native
  capture "web-unknown-native" GET /web/__route-registry-absent__ spa-html native
  capture "web-unknown-trailing-slash-native" GET /web/__route-registry-absent__/ spa-html native
  stop_server

  # Compare each case
  for name in workflows-no-slash workflows-trailing-slash vector-indexes-no-slash vector-indexes-trailing-slash agent-builder-no-slash agent-builder-trailing-slash api-boards-no-slash api-boards-trailing-slash; do
    diff -u "$LAB/$name-original.record" "$LAB/$name-native.record"
    cmp "$LAB/$name-original.body" "$LAB/$name-native.body"
    printf 'PASS %s\n' "$name"
  done

  # Web routes use SPA fallback - compare only status and headers, not body
  for name in web-root web-root-trailing-slash web-unknown web-unknown-trailing-slash; do
    diff -u "$LAB/$name-original.record" "$LAB/$name-native.record"
    printf 'PASS %s\n' "$name"
  done

  echo "All trailing-slash oracle cases passed."
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} LAB=${LAB:?} ROOT=${ROOT:?} PROBE=${PROBE:?} DIOXUS_UI_DIST=${DIOXUS_UI_DIST:?} REGENERATE=${REGENERATE:-no} run_inner
else
  app=${1:?usage: run-factory-trailing-slash-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY DIOXUS_PUBLIC_DIR [--write-registry]}
  probe=${2:?usage: run-factory-trailing-slash-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY DIOXUS_PUBLIC_DIR [--write-registry]}
  ui_dist=${3:?usage: run-factory-trailing-slash-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY DIOXUS_PUBLIC_DIR [--write-registry]}
  mode=${4:-}
  [[ -z $mode || $mode == --write-registry ]] || { echo "Unknown option: $mode" >&2; exit 2; }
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
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-trailing-slash.XXXXXX")
  chmod 700 "$LAB"
  trap 'rm -rf "$LAB"' EXIT
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  REGENERATE=no
  [[ $mode == --write-registry ]] && REGENERATE=yes
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
    --ro-bind / / --bind "$ROOT" "$ROOT" --bind "$LAB" "$LAB" --bind "$LAB/mastra" "$APP/.mastra" \
    --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv LAB "$LAB" --setenv ROOT "$ROOT" --setenv PROBE "$PROBE" \
    --setenv DIOXUS_UI_DIST "$DIOXUS_UI_DIST" --setenv REGENERATE "$REGENERATE" \
    /bin/bash "$ROOT/run-factory-trailing-slash-http-oracle.sh" --inner
fi
