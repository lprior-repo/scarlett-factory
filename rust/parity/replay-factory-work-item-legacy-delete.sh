#!/usr/bin/env bash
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
LAB=$(mktemp -d "${TMPDIR:-/tmp}/work-item-legacy-delete.XXXXXX")
mkdir -p "$LAB/home"
chmod 700 "$LAB" "$LAB/home"
server=''
cleanup() {
  [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true
  [[ -z $server ]] || wait "$server" 2>/dev/null || true
  rm -rf -- "$LAB"
}
trap cleanup EXIT
start_original() {
  local log="$LAB/original.log" deadline=$((SECONDS + 60))
  setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
    DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
    MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run \
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=legacy-delete-parity-only PORT=4127 HOST=127.0.0.1 \
    MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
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
# Initialize vendor schemas while no split cards exist; dry-run mode serves the frozen table.
start_original
stop_original
while IFS= read -r case; do
  input="$LAB/$case.jsonl"
  recording="$LAB/$case-recording"
  native_log="$LAB/$case-native.log"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/factory-work-item-legacy-delete-fixtures.sh"; factory_work_item_legacy_delete_fixtures_sql)
  if [[ $case == legacy-parent-relation-pair ]]; then
    jq -c 'select(.name == "legacy-parent-cycle-is-rejected" or .name == "legacy-parent-link-to-boardless-pr")' \
      "$ROOT/work-item-legacy-delete-input.jsonl" | sort > "$input"
  else
    jq -c --arg name "$case" 'select(.name == $name)' "$ROOT/work-item-legacy-delete-input.jsonl" > "$input"
  fi
  mkdir -p "$recording"
  chmod 700 "$recording"
  "$RECORDER" app record "$recording" --name "$case" --http --port 4127 --no-traps --normalize timestamps \
    --inputs "$input" --ready 'GET /health' --ready-timeout 60 -- \
    env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
      DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=legacy-delete-parity-only PORT=4127 HOST=127.0.0.1 \
      MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev
  # Keep each request at the same legacy baseline; its response may contain dynamic fields.
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/factory-work-item-legacy-delete-fixtures.sh"; factory_work_item_legacy_delete_fixtures_sql)
  native_wrapper="$LAB/native-only-$case"
  printf '#!/bin/bash\nexport PATH=/nonexistent DATABASE_URL=%q SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run\nexec %q "$@" >>%q 2>&1\n' \
    "$DATABASE_URL" "$BINARY" "$native_log" > "$native_wrapper"
  chmod 700 "$native_wrapper"
  if ! "$RECORDER" app replay "$recording" --build "$native_wrapper" --json > "$LAB/$case-replay.json"; then
    jq . "$LAB/$case-replay.json"
    cat "$native_log" >&2
    exit 1
  fi
  expected_cases=1
  [[ $case != legacy-parent-relation-pair ]] || expected_cases=2
  jq -e --argjson total "$expected_cases" '.total == $total and .passed == .total and .fallback.cases == 0' \
    "$LAB/$case-replay.json" >/dev/null
  case "$case" in
    legacy-patch-work-card)
      sql="SELECT title='Legacy card updated' AND description='after' AND revision=2 FROM work_items WHERE id='d5000000-0000-4000-8000-000000000031'"
      ;;
    legacy-patch-without-project)
      sql="SELECT title='Legacy card without project' AND description='before' AND revision=1 FROM work_items WHERE id='d5000000-0000-4000-8000-000000000051'"
      ;;
    legacy-parent-relation-pair)
      sql="SELECT (SELECT parent_work_item_id='d5000000-0000-4000-8000-000000000031' AND revision=2 FROM work_items WHERE id='d5000000-0000-4000-8000-000000000041') AND (SELECT parent_work_item_id IS NULL FROM work_items WHERE id='d5000000-0000-4000-8000-000000000031')"
      ;;
    legacy-boardless-pr-is-already-assigned)
      sql="SELECT board='work' AND stages='[\"intake\"]'::jsonb AND revision=2 FROM work_items WHERE id='d5000000-0000-4000-8000-000000000041'"
      ;;
    legacy-delete-review-child)
      sql="SELECT (SELECT count(*) FROM work_items WHERE id='d5000000-0000-4000-8000-000000000021')=0 AND (SELECT parent_work_item_id IS NULL FROM work_items WHERE id='d5000000-0000-4000-8000-000000000022')"
      ;;
  esac
  psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -c "$sql" | grep -qx t
done <<'CASES'
legacy-patch-work-card
legacy-patch-without-project
legacy-parent-relation-pair
legacy-boardless-pr-is-already-assigned
legacy-delete-review-child
CASES
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('f5000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
        'migrated split fixture', now(), now());
INSERT INTO factory_board_items
    (id, org_id, factory_project_id, work_item_id, stages, stage_history, sessions,
     created_by, created_at, updated_at)
VALUES ('f5000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
        'f5000000-0000-4000-8000-000000000002', '[]', '[]', '{}', 'local', now(), now());
SQL
refusal_log="$LAB/dry-run-migrated.log"
# The shipped entry requires the key before storage starts (src/mastra/index.ts:137),
# so the dry-run guard is only reachable with a key set.
setsid env -i PATH=/nonexistent DATABASE_URL="$DATABASE_URL" \
  SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
  FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run PORT=4128 \
  "$BINARY" >"$refusal_log" 2>&1 &
refusal_pid=$!
for ((i=0; i<100; i++)); do
  if grep -Fq 'MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run cannot serve a database with migrated board items.' "$refusal_log"; then
    break
  fi
  if curl -fsS --max-time .1 http://127.0.0.1:4128/health >/dev/null 2>&1; then
    kill -TERM -- "-$refusal_pid" 2>/dev/null || true
    wait "$refusal_pid" 2>/dev/null || true
    printf 'Native dry-run served a database with migrated board items.\n' >&2
    exit 1
  fi
  sleep .05
done
if ! grep -Fq 'MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run cannot serve a database with migrated board items.' "$refusal_log"; then
  kill -TERM -- "-$refusal_pid" 2>/dev/null || true
  wait "$refusal_pid" 2>/dev/null || true
  cat "$refusal_log" >&2
  printf 'Native dry-run did not refuse migrated board items.\n' >&2
  exit 1
fi
set +e
wait "$refusal_pid"
refusal_status=$?
set -e
[[ $refusal_status != 0 ]]
printf 'Legacy PATCH/DELETE matched; native dry-run rejected migrated board items.\n'
