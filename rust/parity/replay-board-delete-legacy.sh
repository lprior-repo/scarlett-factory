#!/usr/bin/env bash
# Record a legacy dry-run board delete refusal from the original, then replay it native-only.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 2)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
  printf 'Usage in disposable lab: %s <shipped-factory-app> <native-dev-binary>\n' "$0" >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use an isolated loopback namespace.\n' >&2; exit 2; }
done </proc/net/dev
APP=$(realpath -e -- "$1")
BINARY=$(realpath -e -- "$2")
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
RECORDER=${RECORDER:-$(command -v rust-anything)}
LAB=$(mktemp -d "${TMPDIR:-/tmp}/board-delete-legacy.XXXXXX")
mkdir -p "$LAB/home"
chmod 700 "$LAB" "$LAB/home"
PROJECT=a1000000-0000-4000-8000-000000000001
BOARD=legacy-occupied
CARD=d5000000-0000-4000-8000-000000000061
ORIGINAL_ENV=(env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
  DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1
  MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run
  FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  FACTORY_STATE_SECRET=legacy-delete-parity-only PORT=4127 HOST=127.0.0.1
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
    if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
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
# Initialize vendor schemas first: the fixtures insert into factory_projects.
start_original
stop_original
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/factory-work-item-legacy-delete-fixtures.sh"; factory_work_item_legacy_delete_fixtures_sql)
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<SQL
DELETE FROM work_items WHERE id = '$CARD';
DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id = '$PROJECT' AND board_key = '$BOARD';
DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = '$PROJECT' AND board_key = '$BOARD';
SQL
# Create the custom board through the original in legacy mode, then place one stored card on it.
start_original
project_url=http://127.0.0.1:4127/web/factory/projects/$PROJECT
curl -fsS --max-time 10 -H 'Accept: application/json' "$project_url/boards" >/dev/null
curl -fsS --max-time 10 -H 'Accept: application/json' -H 'Content-Type: application/json' \
  --data "{\"key\":\"$BOARD\",\"name\":\"$BOARD\",\"description\":null,\"phases\":[{\"key\":\"open\",\"name\":\"Open\",\"kind\":\"resting\"},{\"key\":\"done\",\"name\":\"Done\",\"kind\":\"terminal\"}]}" \
  "$project_url/boards" >/dev/null
stop_original
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<SQL
INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES (
  '$CARD', 'local', '$PROJECT', '$BOARD', NULL, NULL, NULL, 'Legacy occupied card', NULL,
  '["open"]', '[]', '{}', '{}', NULL, 1, 'local', '2026-01-15T00:00:00Z', '2026-01-15T00:00:00Z'
);
SQL
input=$LAB/board-delete-legacy.jsonl
printf '%s\n' "{\"name\":\"legacy-board-delete-occupied-refused\",\"method\":\"DELETE\",\"path\":\"/web/factory/projects/$PROJECT/boards/$BOARD?expectedRevision=1\"}" > "$input"
recording=$LAB/recording
native_log=$LAB/native.log
mkdir -p "$recording"
chmod 700 "$recording"
"$RECORDER" app record "$recording" --name legacy-board-delete --http --port 4127 --no-traps --normalize timestamps \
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
jq -e '.total == 1 and .passed == .total and .fallback.cases == 0' "$LAB/replay.json" >/dev/null
# A refused delete must leave the stored card untouched.
psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM work_items WHERE id='$CARD' AND board='$BOARD'" | grep -qx 1
printf 'legacy board delete dry-run replay: passed\n'
