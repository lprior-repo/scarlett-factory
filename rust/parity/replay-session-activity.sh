#!/usr/bin/env bash
# Cold local GET /session-activity oracle and native-only replay; loopback + disposable DB only.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
  printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${PGPORT:-54339}/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Use the disposable Scarlett database in a loopback-only namespace.\n' >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  [[ ${interface//[[:space:]]/} == lo ]] || {
    printf 'Run session activity replay in a loopback-only network namespace.\n' >&2
    exit 2
  }
done </proc/net/dev
for tool in curl jq psql realpath; do
  command -v "$tool" >/dev/null || { printf 'Missing %s\n' "$tool" >&2; exit 2; }
done
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
  [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || {
    printf 'Refusing: original lab contains a runtime env file.\n' >&2; exit 2;
  }
done
recording=$(mktemp -d "${TMPDIR:-/tmp}/session-activity-replay.XXXXXX")
mkdir -p "$recording/home"
printf 'Private cold session-activity replay: %s\n' "$recording"
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_COLD_SESSIONS=yes SCARLETT_PARITY_SOURCE_CONTROL=github
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=session-activity-private-oracle HOME="$recording/home"
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN
unset FACTORY_API_KEY FACTORY_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
base=http://127.0.0.1
cold=/web/factory/projects/a1000000-0000-4000-8000-000000000012/session-activity

server=''
stop_server() {
  if [[ -n $server ]]; then
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=''
  fi
}
trap stop_server EXIT
start_server() {
  local label=$1 port=$2
  shift 2
  PORT=$port HOST=127.0.0.1 RUST_ANYTHING_FALLBACK_JOURNAL="$recording/$label.journal" \
    setsid "$@" >"$recording/$label.log" 2>&1 &
  server=$!
  for ((attempt=0; attempt<100; attempt++)); do
    if curl -fsS --max-time 2 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then return; fi
    kill -0 "$server" || break
    sleep .2
  done
  cat -- "$recording/$label.log" >&2
  return 1
}
header() {
  awk -v key="$1" 'tolower($1) == key ":" { sub(/^[^:]+:[[:space:]]*/, ""); sub(/\r$/, ""); print }' "$2"
}
verify_snapshot() {
  local label=$1 prefix=$recording/$1 etag code
  # Given reusable project-Q rows plus activity-owned cards, sessions, and decisions are seeded,
  # and cold session reads are explicitly enabled. When the original receives this GET,
  # Then its exact status/omission/count contract is checked before any native comparison.
  curl -fsS --max-time 10 -D "$prefix.headers" "$base:$port$cold" >"$prefix.json"
  jq -e '.runningSessionIds == [] and .parkedSessionIds == [] and .sessionHeldCardIds == [] and
    .cardStatuses == {
      "76200000-0000-4000-8000-000000000002":"waiting",
      "76200000-0000-4000-8000-000000000003":"waiting",
      "76200000-0000-4000-8000-000000000006":"waiting",
      "76200000-0000-4000-8000-000000000007":"waiting"
    } and .cards == {working:0,waiting:4}' "$prefix.json" >/dev/null || {
    cat -- "$prefix.json" >&2; return 1;
  }
  etag=$(header etag "$prefix.headers")
  [[ -n $etag ]]
  [[ $(header cache-control "$prefix.headers") == 'private, no-cache' ]]
  printf '%s\n' "$etag" >"$prefix.etag"
  code=$(curl -sS --max-time 10 -H "If-None-Match: $etag" -D "$prefix.304.headers" \
    -o "$prefix.304" -w '%{http_code}' "$base:$port$cold")
  [[ $code == 304 && ! -s $prefix.304 ]]
  [[ $(header etag "$prefix.304.headers") == "$etag" ]]
  [[ $(header cache-control "$prefix.304.headers") == 'private, no-cache' ]]
}
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-rows-fixtures.sql"
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/session-activity-fixtures.sh"; session_activity_fixtures_sql)
start_server original 4127 env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
port=4127
verify_snapshot original
curl -fsS --max-time 10 \
  "$base:$port/web/factory/projects/a1000000-0000-4000-8000-000000000011/session-activity" |
  jq -e '. == {runningSessionIds:[],parkedSessionIds:[],cardStatuses:{},sessionHeldCardIds:[],cards:{working:0,waiting:0}}' >/dev/null
stop_server

native="$recording/native-only"
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native"
chmod +x "$native"
count=$(wc -l <"$source_dir/session-activity-inputs.jsonl")
PORT=4127 "$recorder" app record "$recording" --name session-activity --http --no-traps \
  --inputs "$source_dir/session-activity-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 \
  -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$recording" --build "$native" --json >"$recording/replay.json" || {
  cat -- "$recording/replay.json"
  exit 1
}
jq -e --argjson count "$count" '.passed == $count and .total == $count and .fallback.names == []' \
  "$recording/replay.json" >/dev/null || { cat -- "$recording/replay.json"; exit 1; }

start_server native 4128 "$native"
port=4128
verify_snapshot native
cmp -- "$recording/original.json" "$recording/native.json"
cmp -- "$recording/original.etag" "$recording/native.etag"
[[ ! -s $recording/native.journal ]]
stop_server
printf 'PASS: original expectation, exact response/ETag, conditional 304, and %s native-only HTTP replay case.\n' "$count"
