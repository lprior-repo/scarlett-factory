#!/usr/bin/env bash
# Cold local GET /session-activity over a pull-request card whose session reference is null:
# original 500 oracle and native-only replay; loopback + disposable DB only.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
  printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Use the disposable Scarlett database in a loopback-only namespace.\n' >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  [[ ${interface//[[:space:]]/} == lo ]] || {
    printf 'Run session activity PR null-ref replay in a loopback-only network namespace.\n' >&2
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
recording=$(mktemp -d "$lab/session-activity-pr-null-ref-replay.XXXXXX")
mkdir -p "$recording/home"
printf 'Private session-activity PR null-ref replay: %s\n' "$recording"
recorder_home=$HOME
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_COLD_SESSIONS=yes SCARLETT_PARITY_SOURCE_CONTROL=github
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=session-activity-pr-null-ref-private-oracle HOME="$recording/home"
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
# Card 12 gets a pull-request source for this replay only; the source row is removed on exit so
# the shared fixtures stay as the other session-activity replays expect them.
pr_source_sql="DELETE FROM factory_work_item_sources WHERE id = '76500000-0000-4000-8000-000000000012'"
cleanup() {
  stop_server
  psql "$DATABASE_URL" -Xq -c "$pr_source_sql" >/dev/null 2>&1 || true
}
trap cleanup EXIT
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
# Given project Q's activity fixtures, where card 12 is a pull request whose sessions map holds a
# null reference. When the original serves this GET, Then pull-request indexing reads `startedBy`
# on that null and answers 500.
verify_failure() {
  local label=$1 prefix=$recording/$1 code
  code=$(curl -sS --max-time 10 -D "$prefix.headers" -o "$prefix.json" -w '%{http_code}' "$base:$port$cold")
  [[ $code == 500 ]] || { cat -- "$prefix.json" >&2; return 1; }
  [[ $(jq -r '.error' "$prefix.json") == internal_error ]] || { cat -- "$prefix.json" >&2; return 1; }
  [[ $(jq -r '.message' "$prefix.json") == "Cannot read properties of null (reading 'startedBy')" ]] || { cat -- "$prefix.json" >&2; return 1; }
}
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-rows-fixtures.sql"
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/session-activity-fixtures.sh"; session_activity_fixtures_sql)
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -c "$pr_source_sql" -c "
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider, integration_id,
    source_type, external_id, source_key, key, url, labels, metadata, state, created_at, updated_at)
VALUES ('76500000-0000-4000-8000-000000000012', 'local', 'a1000000-0000-4000-8000-000000000012',
    '76100000-0000-4000-8000-000000000012', 'github', 'github', 'pull-request',
    'pull-request:fixture/activity#12', 'fixture/activity#12', 'fixture/activity#12',
    'https://github.com/fixture/activity/pull/12', '[]', '{}', 'attached',
    '2026-03-02T00:00:00Z', '2026-03-02T00:00:00Z')"
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -c \
  "UPDATE factory_board_items SET sessions = '{\"planning\":null}'::jsonb WHERE id = '76200000-0000-4000-8000-000000000012' AND factory_project_id = 'a1000000-0000-4000-8000-000000000012'"
start_server original 4127 env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
port=4127
verify_failure original
stop_server
native="$recording/native-only"
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native"
chmod +x "$native"
count=$(wc -l <"$source_dir/session-activity-null-ref-inputs.jsonl")
PORT=4127 HOME="$recorder_home" "$recorder" app record "$recording" --name session-activity-pr-null-ref --http --no-traps \
  --inputs "$source_dir/session-activity-null-ref-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 \
  -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
HOME="$recorder_home" "$recorder" app replay "$recording" --build "$native" --json >"$recording/replay.json" || {
  cat -- "$recording/replay.json"
  exit 1
}
jq -e --argjson count "$count" '.passed == $count and .total == $count and .fallback.names == []' \
  "$recording/replay.json" >/dev/null || { cat -- "$recording/replay.json"; exit 1; }
start_server native 4128 "$native"
port=4128
verify_failure native
cmp -- "$recording/original.json" "$recording/native.json"
[[ ! -s $recording/native.journal ]]
stop_server
printf 'PASS: original pull-request null-ref 500, exact native body, and %s native-only HTTP replay cases.\n' "$count"
