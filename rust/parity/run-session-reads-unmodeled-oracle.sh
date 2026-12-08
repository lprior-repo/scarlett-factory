#!/usr/bin/env bash
# Replays the unmodeled session-read shapes against the native dev binary and byte-compares the
# responses with session-reads-unmodeled-golden.jsonl (recorded from the shipped original by
# record-session-reads-unmodeled.sh).
set -euo pipefail

app=$(realpath -e -- "${1:?usage: run-session-reads-unmodeled-oracle.sh SHIPPED_FACTORY_APP NATIVE_DEV_BINARY}")
probe=$(realpath -e -- "${2:?native dev binary required}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
golden="$root/session-reads-unmodeled-golden.jsonl"
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { echo "Refusing runtime env file: $file" >&2; exit 2; }
done
for tool in bwrap initdb pg_ctl createdb psql curl jq npm node; do
  command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
done
lab=$(mktemp -d "${TMPDIR:-/tmp}/session-reads-unmodeled-oracle.XXXXXX")
chmod 700 "$lab"
mkdir -p "$lab/home" "$lab/mastra" "$lab/pgsock" "$lab/tmp"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$lab/tmp" \
  --ro-bind / / --bind "$lab" "$lab" --bind "$lab/mastra" "$app/.mastra" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" \
  --setenv APP "$app" --setenv PROBE "$probe" --setenv ROOT "$root" --setenv LAB "$lab" \
  --setenv GOLDEN "$golden" \
  --setenv SCARLETT_PARITY_PG_PORT "$SCARLETT_PARITY_PG_PORT" --setenv SCARLETT_PARITY_DB "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" \
  /bin/bash -c '
set -euo pipefail
cd "$APP"
db=${SCARLETT_PARITY_DB:-scarlett_rust_parity}
port=${SCARLETT_PARITY_PG_PORT:?}
pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $port -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
createdb -h 127.0.0.1 -p "$port" -U factory "$db"
start_original() {
  setsid env -i PATH="$PATH" HOME="$HOME" PGHOST=127.0.0.1 PGPORT=$port PGUSER=factory \
    DATABASE_URL=postgres://factory:factory@127.0.0.1:$port/$db SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 npm_config_update_notifier=false FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 \
    MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$LAB/original.log" 2>&1 & server=$!
  wait_ready "$LAB/original.log"
}
start_native() {
  setsid env -i PATH=/nonexistent HOME="$HOME" DATABASE_URL=postgres://factory:factory@127.0.0.1:$port/$db \
    SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_COLD_SESSIONS=yes FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" PORT=4127 "$PROBE" >"$LAB/native.log" 2>&1 & server=$!
  wait_ready "$LAB/native.log"
}
wait_ready() {
  local log=$1 deadline=$((SECONDS + 60))
  while (( SECONDS < deadline )); do
    curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
    kill -0 "$server" || { cat "$log" >&2; return 1; }
    sleep .2
  done
  cat "$log" >&2; return 1
}
stop_server() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=""; }
replay() {
  local input=$1 output=$2 line name method path status header
  : >"$output"
  while IFS= read -r line; do
    [[ -n $line ]] || continue
    name=$(jq -r .name <<<"$line"); method=$(jq -r .method <<<"$line"); path=$(jq -r .path <<<"$line")
    local -a args=(-g -sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w "%{http_code}")
    while IFS= read -r -d "" header; do args+=(-H "$header"); done < <(jq -j "(.headers // {}) | to_entries[] | \"\\(.key): \\(.value)\\u0000\"" <<<"$line")
    status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
    jq -ncS --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '"'"'
      {
        name: $name, status: $status,
        body: (if $body == "" then null else (try ($body | fromjson) catch $body) end),
        headers: ($headers | split("\n") | map(
          sub("\r$"; "") | capture("^(?<key>[^:]+): *(?<value>.*)$")
          | .key |= ascii_downcase
          | select(.key == "content-type" or .key == "vary" or (.key | startswith("access-control-")))
        ) | from_entries)
      }'"'"' >>"$output"
  done <"$input"
}
inputs="$ROOT/session-reads-unmodeled-inputs.jsonl"
# The original creates its tables on first start; then load the disposable fixtures.
start_original; stop_server
psql -h 127.0.0.1 -p "$port" -U factory "$db" -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/session-reads-unmodeled-fixtures.sh"; session_reads_unmodeled_fixtures_sql)
start_native; replay "$inputs" "$LAB/native"; stop_server
if ! cmp -s "$GOLDEN" "$LAB/native"; then
  diff -u "$GOLDEN" "$LAB/native" >&2 || true
  exit 1
fi
printf "session-reads unmodeled oracle passed: %s cases\n" "$(wc -l <"$GOLDEN")"
'
