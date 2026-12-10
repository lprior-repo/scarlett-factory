#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
mention_rows() {
  local db=$1
  local sql
  sql=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT string_agg(
  format('SELECT %L AS tbl, t::text AS row FROM %I t WHERE t::text LIKE %L %s',
    table_name, table_name, '%usw-%',
    'AND t::text NOT LIKE ''%usw-parked%'' AND t::text NOT LIKE ''%usw-idle%'''),
  ' UNION ALL ' ORDER BY table_name)
FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE';
SQL
)
  psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "$sql" |
    sed -E 's/[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9:.]+(\+00(:00)?|Z)?/TS/g; s/call_[0-9a-f]+/call_<id>/g; s/^([a-z_]+\|\()[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/\1<uuid>/' | sort
}
sandbox_dirs() {
  local base=$1
  if [[ -d $base ]]; then
    (cd "$base" && find . -mindepth 1 -maxdepth 3 -type d | sort)
  fi
}
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server= fake_a=
  cleanup() {
    for pid in "$server" "$fake_a"; do
      [[ -z $pid ]] || kill -TERM -- "-$pid" 2>/dev/null || true
    done
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 30 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  setsid env -i PATH="$PATH" HOME="$HOME" FAKE_PROVIDER_PORT=4131 FAKE_PROVIDER_TOOL=create-workflow \
    FAKE_PROVIDER_LOG="$LAB/provider-a.jsonl" \
    "$FAKE_PROVIDER_SERVER" >"$LAB/provider-a.log" 2>&1 &
  fake_a=$!
  wait_ready() {
    local port=$1 pid=$2 log=$3 deadline=$((SECONDS + 90))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1 && return
      kill -0 "$pid" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start() {
    local kind=$1 log
    if [[ $kind == original ]]; then
      log="$LAB/original.log"
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      log="$LAB/native.log"
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
        SCARLETT_PARITY_COLD_SESSIONS=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    wait_ready 4127 "$server" "$log"
  }
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  wait_ready 4131 "$fake_a" "$LAB/provider-a.log"
  start original
  stop
  "$root/sql/web-user-session-writes-fixtures.sh" "$db"
  mention_rows "$db" >"$LAB/before.txt"
  start original
  if ! node "$root/capture-web-user-session-writes.mjs" original >"$LAB/http.json"; then
    cat "$LAB/original.log" >&2
    exit 1
  fi
  stop
  mention_rows "$db" >"$LAB/rows.txt"
  sandbox_dirs "$LAB/home/src/isoloated/scarlett" >"$LAB/dirs.txt"
  jq -n --slurpfile http "$LAB/http.json" --rawfile before "$LAB/before.txt" --rawfile rows "$LAB/rows.txt" \
    --rawfile dirs "$LAB/dirs.txt" \
    '{requests:$http[0].requests, before:($before|rtrimstr("\n")), after:($rows|rtrimstr("\n")), sandboxDirs:($dirs|split("\n")|map(select(length>0)))}' \
    >"$LAB/original.json"
  if [[ -z $BINARY ]]; then
    printf '%s\n' "--- ORIGINAL ---"
    jq -c '.requests[]' "$LAB/original.json"
    jq -c '{before, after, sandboxDirs}' "$LAB/original.json"
    exit
  fi
  dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  rm -rf "$LAB/home/src"
  start native
  stop
  "$root/sql/web-user-session-writes-fixtures.sh" "$db"
  mention_rows "$db" >"$LAB/native-before.txt"
  start native
  if ! node "$root/capture-web-user-session-writes.mjs" native >"$LAB/native-http.json"; then
    cat "$LAB/native.log" >&2
    exit 1
  fi
  stop
  mention_rows "$db" >"$LAB/native-rows.txt"
  sandbox_dirs "$LAB/home/src/isoloated/scarlett" >"$LAB/native-dirs.txt"
  jq -n --slurpfile native "$LAB/native-http.json" --rawfile before "$LAB/native-before.txt" \
    --rawfile rows "$LAB/native-rows.txt" --rawfile dirs "$LAB/native-dirs.txt" \
    '{requests:$native[0].requests, before:($before|rtrimstr("\n")), after:($rows|rtrimstr("\n")), sandboxDirs:($dirs|split("\n")|map(select(length>0)))}' \
    >"$LAB/native-full.json"
jq -c '.requests[] | select((.name | IN("registerProvider","createSession","selectModel","sendMessage","parkedTerminal","parkedLiveApprove","parkedLiveApproveAgain","parkedLiveUnknownToolCall")) | not) | select((.name | startswith("start")) | not)' "$LAB/original.json" >"$LAB/original-requests.jsonl"
delegated=$(jq '[.requests[] | select(.name | startswith("start"))] | length' "$LAB/original.json")
jq -c '.requests[]' "$LAB/native-full.json" >"$LAB/native-requests.jsonl"
diff -u "$LAB/original-requests.jsonl" "$LAB/native-requests.jsonl"
diff -u <(jq -cS '{before, after: (.after | split("\n") | map(select(startswith("mastra_threads|") | not)) | join("\n")), sandboxDirs}' "$LAB/original.json") \
  <(jq -cS '{before, after: (.after | split("\n") | map(select(startswith("mastra_threads|") | not)) | join("\n")), sandboxDirs}' "$LAB/native-full.json")
test "$(jq -r '.after | split("\n") | map(select(startswith("mastra_threads|"))) | length' "$LAB/native-full.json")" = 0
printf "Matched %s user-session write cases against the original. %s sandbox/start cases stay delegated to the original.\n" \
  "$(jq '.requests|length' "$LAB/native-full.json")" "$delegated"
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-web-user-session-writes.sh <Scarlett app checkout> [native binary]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash \
    "$root/capture-web-user-session-writes.sh" "$app" ${binary:+"$binary"}
fi
export CARGO_TARGET_DIR="${FAKE_PROVIDER_TARGET_DIR:-/tmp/web-user-session-writes-fake-provider-target}"
FAKE_PROVIDER_SERVER=$("$root/build-fake-provider.sh")
lab=$(mktemp -d "${TMPDIR:-/tmp}/usw-lab.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" \
  /bin/bash "$root/capture-web-user-session-writes.sh" --inner
cp "$lab/original.json" "$root/web-user-session-writes-original.json"
