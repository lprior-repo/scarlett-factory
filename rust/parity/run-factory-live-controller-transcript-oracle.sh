#!/usr/bin/env bash
set -euo pipefail

app=$(realpath -e -- "${1:?usage: run-factory-live-controller-transcript-oracle.sh SHIPPED_FACTORY_APP NATIVE_DEV_BINARY}")
probe=$(realpath -e -- "${2:?native dev binary required}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { echo "Refusing runtime env file: $file" >&2; exit 2; }
done
for tool in bwrap initdb pg_ctl createdb psql curl jq npm node; do
  command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
mkdir -p "$lab/home" "$lab/mastra" "$lab/pgsock"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
[[ -d "$app/.mastra" && -d "$app/src/mastra/public" ]] || {
  echo "Expected a prepared original app reference" >&2
  exit 2
}
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
  --ro-bind / / --bind "$lab" "$lab" --bind "$lab/mastra" "$app/.mastra" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" \
  --setenv APP "$app" --setenv PROBE "$probe" --setenv ROOT "$root" --setenv LAB "$lab" \
  /bin/bash -c '
set -euo pipefail
cd "$APP"
pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
start_original() {
  setsid env -i PATH="$PATH" HOME="$HOME" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
    DATABASE_URL=postgres://factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 npm_config_update_notifier=false FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 \
    MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$LAB/original.log" 2>&1 & server=$!
  wait_ready "$LAB/original.log"
}
start_native() {
  setsid env -i PATH=/nonexistent HOME="$HOME" DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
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
    local -a args=(-sS --max-time 60 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w "%{http_code}")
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
compare_pair() { cmp "$1" "$2" || { diff -u "$1" "$2" >&2; exit 1; }; }
inputs="$LAB/inputs"
capture_case="$ROOT/factory-live-controller-transcript-inputs.jsonl"
capture_path=$(jq -r .path "$capture_case")
cat "$capture_case" "$ROOT/session-reads-inputs.jsonl" "$ROOT/factory-session-reads-project-inputs.jsonl" >"$inputs"
start_original; replay "$inputs" "$LAB/original-cold"; stop_server
start_native; replay "$inputs" "$LAB/native-cold"; stop_server
compare_pair "$LAB/original-cold" "$LAB/native-cold"
psql -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/transcript-fixtures.sh"; transcript_fixtures_sql)
start_original; stop_server
psql -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity -Xq -v ON_ERROR_STOP=1 -f "$ROOT/project-storage-fixtures.sql"
psql -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/session-storage-fixtures.sh"; session_storage_fixtures_sql)
psql -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/factory-session-reads-project-fixtures.sh"; factory_session_reads_project_fixtures_sql)
psql -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity -Xq -v ON_ERROR_STOP=1 \
  -v "capture=$(jq -c . "$ROOT/factory-live-controller-http-original.json")" \
  -f <(. "$ROOT/sql/factory-live-controller-transcript-fixtures.sh"; factory_live_controller_transcript_fixtures_sql)
start_original; replay "$inputs" "$LAB/original-seeded"; stop_server
start_native; replay "$inputs" "$LAB/native-seeded"
curl -sS --max-time 60 -o "$LAB/capture-native.json" "http://127.0.0.1:4127$capture_path"
stop_server
compare_pair "$LAB/original-seeded" "$LAB/native-seeded"
jq -e --slurpfile cap "$ROOT/factory-live-controller-http-original.json" '"'"'
  ($cap[0].transcript) == . and ($cap[0].transcript | type) == "object"
'"'"' "$LAB/capture-native.json" >/dev/null
cmp <(jq -c .transcript "$ROOT/factory-live-controller-http-original.json") <(jq -c . "$LAB/capture-native.json") || {
  echo "captured transcript mismatch:" >&2
  diff <(jq -c .transcript "$ROOT/factory-live-controller-http-original.json") <(jq -c . "$LAB/capture-native.json") >&2 || true
  exit 1
}
printf "live controller transcript oracle parity passed (cold, seeded, captured wire)\n"
printf "cases: original-cold=%s native-cold=%s original-seeded=%s native-seeded=%s\n" \
  "$(wc -l <"$LAB/original-cold")" "$(wc -l <"$LAB/native-cold")" \
  "$(wc -l <"$LAB/original-seeded")" "$(wc -l <"$LAB/native-seeded")"
'
