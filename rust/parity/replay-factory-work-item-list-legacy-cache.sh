#!/usr/bin/env bash
# Record the legacy (dry-run) work-item list cache from the original, then replay it native-only.
# Covers: cache miss, same-version hit, version change inside the TTL (LegacyChangedAt), and the
# repeated read after that error, which must not refresh the cache.
set -euo pipefail
if (($# != 3)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ! ${DATABASE_URL:-} =~ ^postgres://factory:factory@127\.0\.0\.1:([0-9]+)/${SCARLETT_PARITY_DB:-scarlett_rust_parity}$ ]]; then
  printf 'Usage in disposable lab: %s <lab> <recorder> <native-dev-binary>\n' "$0" >&2
  exit 2
fi
PG_PORT=${BASH_REMATCH[1]}
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use an isolated loopback namespace.\n' >&2; exit 2; }
done </proc/net/dev
dropdb -h 127.0.0.1 -p "$PG_PORT" -U factory --if-exists --force ${SCARLETT_PARITY_DB:-scarlett_rust_parity} >/dev/null
createdb -h 127.0.0.1 -p "$PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
APP=$(realpath -e -- "$1")
BINARY=$(realpath -e -- "$3")
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
RECORDER=$2
LAB=$(mktemp -d "${TMPDIR:-/tmp}/list-legacy-cache.XXXXXX")
mkdir -p "$LAB/home"
chmod 700 "$LAB" "$LAB/home"
PORT=${REPLAY_PORT:-4127}
PROJECT=a1000000-0000-4000-8000-000000000001
CARD=d5000000-0000-4000-8000-000000000031
ORIGINAL_ENV=(env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT="$PG_PORT" PGUSER=factory
  DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1
  MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run
  FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  FACTORY_STATE_SECRET=legacy-list-cache-parity-only PORT="$PORT" HOST=127.0.0.1
  MASTRA_AUTO_REFRESH_PROVIDERS=false)
server=''
cleanup() {
  [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true
  [[ -z $server ]] || wait "$server" 2>/dev/null || true
  rm -rf -- "$LAB"
}
trap cleanup EXIT
start_original() {
  local log="$LAB/original.log" deadline=$((SECONDS + 60))
  setsid "${ORIGINAL_ENV[@]}" npm --prefix "$APP" run dev >"$log" 2>&1 &
  server=$!
  while (( SECONDS < deadline )); do
    if curl -fsS --max-time 1 "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; then return; fi
    kill -0 "$server" || { cat "$log" >&2; return 1; }
    sleep .2
  done
  cat "$log" >&2
  printf 'Shipped Factory server did not become ready in legacy mode.\n' >&2
  return 1
}
stop_original() {
  [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true
  [[ -z $server ]] || wait "$server" 2>/dev/null || true
  server=''
}
# Initialize vendor schemas first: the fixture inserts into factory_projects.
start_original
stop_original
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<SQL
DELETE FROM work_items WHERE factory_project_id = '$PROJECT';
DELETE FROM factory_board_items WHERE factory_project_id = '$PROJECT';
DELETE FROM factory_board_versions WHERE factory_project_id = '$PROJECT';
INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES ('$PROJECT', 'local', 'local', 'legacy list cache fixture', 'org',
        '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;
INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES (
  '$CARD', 'local', '$PROJECT', 'work', NULL, NULL, NULL, 'Legacy list cache card', NULL,
  '["planning"]', '[]', '{}', '{}', NULL, 1, 'local', '2026-01-12T00:00:00Z', '2026-01-12T00:00:00Z'
);
SQL
input=$LAB/list-legacy-cache.jsonl
list="/web/factory/projects/$PROJECT/work-items"
{
  printf '%s\n' "{\"name\":\"legacy-list-miss\",\"method\":\"GET\",\"path\":\"$list\"}"
  printf '%s\n' "{\"name\":\"legacy-list-hit\",\"method\":\"GET\",\"path\":\"$list\"}"
  printf '%s\n' "{\"name\":\"legacy-card-patch\",\"method\":\"PATCH\",\"path\":\"/web/factory/work-items/$CARD\",\"headers\":{\"content-type\":\"application/json\"},\"body\":\"{\\\"title\\\":\\\"Legacy list cache card v2\\\",\\\"expectedRevision\\\":1}\"}"
  printf '%s\n' "{\"name\":\"legacy-list-changed\",\"method\":\"GET\",\"path\":\"$list\"}"
  printf '%s\n' "{\"name\":\"legacy-list-changed-again\",\"method\":\"GET\",\"path\":\"$list\"}"
} > "$input"
recording=$LAB/recording
native_log=$LAB/native.log
mkdir -p "$recording"
chmod 700 "$recording"
"$RECORDER" app record "$recording" --name legacy-list-cache --http --port "$PORT" --no-traps --normalize timestamps \
  --inputs "$input" --ready 'GET /health' --ready-timeout 60 -- \
  "${ORIGINAL_ENV[@]}" npm --prefix "$APP" run dev
native_wrapper=$LAB/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent DATABASE_URL=%q SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run\nexec %q "$@" >>%q 2>&1\n' \
  "$DATABASE_URL" "$BINARY" "$native_log" > "$native_wrapper"
chmod 700 "$native_wrapper"
if ! "$RECORDER" app replay "$recording" --build "$native_wrapper" --json > "$LAB/replay.json"; then
  jq . "$LAB/replay.json"
  cat "$native_log" >&2
  exit 1
fi
jq -e '.total == 5 and .passed == .total and .fallback.cases == 0' "$LAB/replay.json" >/dev/null
printf 'legacy work-item list cache replay: passed\n'
