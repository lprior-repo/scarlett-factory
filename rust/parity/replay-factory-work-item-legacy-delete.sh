#!/usr/bin/env bash
set -euo pipefail
if (($# != 2)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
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
mkdir -p "$LAB/home" "$LAB/recording"
chmod 700 "$LAB" "$LAB/home" "$LAB/recording"
server=''
cleanup() {
  [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true
  [[ -z $server ]] || wait "$server" 2>/dev/null || true
  rm -rf -- "$LAB"
}
trap cleanup EXIT
start_original() {
  local log="$LAB/original.log" deadline=$((SECONDS + 60))
  setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
    DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
    MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run \
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=legacy-delete-parity-only PORT=4127 HOST=127.0.0.1 \
    npm --prefix "$APP" run dev >"$log" 2>&1 &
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
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$ROOT/factory-work-item-legacy-delete-fixtures.sql"
  "$RECORDER" app record "$LAB/recording" --name work-item-legacy-delete --http --port 4127 --no-traps \
  --inputs "$ROOT/work-item-legacy-delete-input.jsonl" --ready 'GET /health' --ready-timeout 30 -- \
  env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
    DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
    MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run \
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=legacy-delete-parity-only PORT=4127 HOST=127.0.0.1 \
    npm --prefix "$APP" run dev
# The recorder deleted the target; restore the exact old rows before native replay.
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$ROOT/factory-work-item-legacy-delete-fixtures.sql"
native_wrapper="$LAB/native-only"
printf '#!/bin/bash\nexport PATH=/nonexistent DATABASE_URL=%q SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' \
  "$DATABASE_URL" "$BINARY" > "$native_wrapper"
chmod 700 "$native_wrapper"
"$RECORDER" app replay "$LAB/recording" --build "$native_wrapper" --json > "$LAB/replay.json" || {
  jq '{total,passed,fallback,groups}' "$LAB/replay.json"
  exit 1
}
 jq -e '.total == 5 and .passed == .total and .fallback.names == []' "$LAB/replay.json"
psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -c \
  "SELECT (SELECT count(*) FROM work_items WHERE id='d5000000-0000-4000-8000-000000000021') = 0 AND (SELECT parent_work_item_id IS NULL FROM work_items WHERE id='d5000000-0000-4000-8000-000000000022') AND (SELECT title='Legacy card updated' AND description='after' AND revision=3 AND parent_work_item_id='d5000000-0000-4000-8000-000000000041' FROM work_items WHERE id='d5000000-0000-4000-8000-000000000031') AND (SELECT board IS NULL AND external_source->>'type'='pull-request' AND revision=1 AND parent_work_item_id IS NULL FROM work_items WHERE id='d5000000-0000-4000-8000-000000000041')" | grep -qx t
printf 'Legacy PATCH and DELETE matched: row updates, parent relation checks, PR assignment refusal, target deletion, and Review-child detach.\n'
