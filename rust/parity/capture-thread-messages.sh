#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
app=$(realpath -e -- "${1:?usage: capture-thread-messages.sh SHIPPED_FACTORY_APP [OUT]}")
out=${2:-$root/factory-controller-thread-messages-original.json}
for tool in bwrap initdb pg_ctl createdb psql curl jq npm node; do
  command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
done
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
mkdir -p "$lab/home" "$lab/mastra" "$lab/pgsock"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
  --ro-bind / / --bind "$lab" "$lab" --bind "$lab/mastra" "$app/.mastra" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" \
  --setenv APP "$app" --setenv ROOT "$root" --setenv LAB "$lab" --setenv OUT "$out" \
  /bin/bash -c '
set -euo pipefail
cd "$APP"
pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
wait_ready() {
  local log=$1 deadline=$((SECONDS + 90))
  while (( SECONDS < deadline )); do
    curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
    kill -0 "$server" || { cat "$log" >&2; return 1; }
    sleep .2
  done
  cat "$log" >&2; return 1
}
setsid env -i PATH="$PATH" HOME="$HOME" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
  DATABASE_URL=postgres://factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_DISPOSABLE_DB=yes \
  MASTRA_TELEMETRY_DISABLED=1 npm_config_update_notifier=false FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 \
  MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$LAB/original.log" 2>&1 & server=$!
wait_ready "$LAB/original.log"
psql -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/transcript-fixtures.sh"; transcript_fixtures_sql) >/dev/null
psql -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity -Xq -v ON_ERROR_STOP=1 -f "$ROOT/project-storage-fixtures.sql" >/dev/null
psql -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/session-storage-fixtures.sh"; session_storage_fixtures_sql) >/dev/null
psql -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/factory-controller-thread-messages-fixtures.sh"; factory_controller_thread_messages_fixtures_sql) >/dev/null
replay() {
  local input=$1 output=$2 line name method path status header
  : >"$output"
  while IFS= read -r line; do
    [[ -n $line ]] || continue
    name=$(jq -r .name <<<"$line"); method=$(jq -r .method <<<"$line"); path=$(jq -r .path <<<"$line")
    local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w "%{http_code}")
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
replay "$ROOT/factory-controller-thread-messages-inputs.jsonl" "$LAB/out.json"
kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true
pg_ctl -D "$LAB/pgdata" -m immediate stop >/dev/null 2>&1 || true
'
cp "$lab/out.json" "$out"
rm -rf -- "$lab"
printf "captured %s cases -> %s\n" "$(wc -l <"$out")" "$out"
