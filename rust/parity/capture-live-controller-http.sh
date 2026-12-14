#!/usr/bin/env bash
set -euo pipefail

if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server= fake=
  cleanup() {
    for pid in "$server" "$fake"; do
      [[ -z $pid ]] || kill -TERM -- "-$pid" 2>/dev/null || true
    done
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  setsid env -i PATH="$PATH" HOME="$HOME" FAKE_PROVIDER_PORT=4131 FAKE_PROVIDER_LOG="$LAB/provider.jsonl" \
    "$FAKE_PROVIDER_SERVER" >"$LAB/provider.log" 2>&1 &
  fake=$!
  setsid env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$APP" run dev >"$LAB/original.log" 2>&1 &
  server=$!
  wait_ready() {
    local port=$1 pid=$2 log=$3 deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1 && return
      kill -0 "$pid" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2; return 1
  }
  wait_ready 4131 "$fake" "$LAB/provider.log"
  wait_ready 4127 "$server" "$LAB/original.log"
  if ! "$HTTP_HELPER" >"$LAB/http.json"; then
    cat "$LAB/original.log" >&2
    exit 1
  fi
  psql -XqAt -v ON_ERROR_STOP=1 "$db" -c '
    SELECT COALESCE(json_agg(json_build_object('\''id'\'', id, '\''role'\'', role, '\''type'\'', type,
                         '\''content'\'', content::json, '\''resourceId'\'', "resourceId", '\''threadId'\'', thread_id)
                       ORDER BY COALESCE("createdAtZ", "createdAt" AT TIME ZONE '\''UTC'\''), id), '\''[]'\''::json)
    FROM mastra_messages WHERE thread_id = '\''live-http-thread'\'';' >"$LAB/rows.json"
  if ! jq -e 'map({role,type}) == [{role:"signal",type:"user"},{role:"assistant",type:"v2"}]' "$LAB/rows.json" >/dev/null; then
    jq -c 'map({role,type})' "$LAB/rows.json" >&2
    exit 1
  fi
  jq -s 'map({method,path,model:.body.model,stream:(.body.stream // false)})' "$LAB/provider.jsonl" >"$LAB/provider-requests.json"
  if ! jq -e 'any(.[]; .method == "POST" and .stream)' "$LAB/provider-requests.json" >/dev/null; then
    cat "$LAB/provider-requests.json" >&2
    exit 1
  fi
  jq --slurpfile rows "$LAB/rows.json" --slurpfile provider "$LAB/provider-requests.json" \
    '. + {storedRows:$rows[0],providerRequests:$provider[0]}' "$LAB/http.json"
  exit
fi

APP_SOURCE=$(realpath -e -- "${1:?usage: capture-live-controller-http.sh SHIPPED_FACTORY_APP}")
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
for file in "$APP_SOURCE"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$ROOT/capture-live-controller-http.sh" "$APP_SOURCE"
fi
if [[ -z ${CARGO_TARGET_DIR:-} ]]; then CARGO_TARGET_DIR="$TARGET_REAPER_RUN_ROOT/cargo-target"; fi
mkdir -p -- "$CARGO_TARGET_DIR"
export CARGO_TARGET_DIR
cargo build --locked --manifest-path "$ROOT/../app/Cargo.toml" --bin capture-live-controller-http
HTTP_HELPER=$(realpath -e -- "$CARGO_TARGET_DIR/debug/capture-live-controller-http")
FAKE_PROVIDER_SERVER=$("$ROOT/build-fake-provider.sh")
LAB=$(mktemp -d "${TMPDIR:-$HOME/.cache/tmp}/pg.XXXXXX")
trap 'rm -rf -- "$LAB"' EXIT
mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$APP_SOURCE" . | tar -xf - -C "$LAB/app"
ln -s "$APP_SOURCE/node_modules" "$LAB/app/node_modules"
initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$LAB" "$LAB" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$LAB/app" \
  --setenv LAB "$LAB" --setenv ROOT "$ROOT" --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" \
  --setenv HTTP_HELPER "$HTTP_HELPER" \
  /bin/bash "$ROOT/capture-live-controller-http.sh" --inner
