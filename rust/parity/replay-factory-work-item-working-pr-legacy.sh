#!/usr/bin/env bash
set -euo pipefail
if (($# != 2)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${PGPORT:-54339}/scarlett_rust_parity ]]; then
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
LAB=$(mktemp -d "${TMPDIR:-/tmp}/work-item-legacy-working-pr.XXXXXX")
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
  setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory \
    DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
    MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run \
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=legacy-working-pr-parity-only PORT=4127 HOST=127.0.0.1 \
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
fixtures() {
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/factory-work-item-legacy-delete-fixtures.sh"; factory_work_item_legacy_delete_fixtures_sql)
}
# Initialize vendor schemas while no split cards exist; dry-run mode serves the frozen table.
start_original
stop_original
fixtures
recording="$LAB/recording"
native_log="$LAB/native.log"
mkdir -p "$recording"
chmod 700 "$recording"
"$RECORDER" app record "$recording" --name legacy-working-pr --http --port 4127 --no-traps --normalize timestamps \
  --inputs "$ROOT/work-item-legacy-working-pr-input.jsonl" --ready 'GET /health' --ready-timeout 60 -- \
  env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory \
    DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
    MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run \
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=legacy-working-pr-parity-only PORT=4127 HOST=127.0.0.1 \
    MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev
# Replay from the same legacy baseline the original recorded against.
fixtures
native_wrapper="$LAB/native-only"
printf '#!/bin/bash\nexport PATH=/nonexistent DATABASE_URL=%q SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run\nexec %q "$@" >>%q 2>&1\n' \
  "$DATABASE_URL" "$BINARY" "$native_log" > "$native_wrapper"
chmod 700 "$native_wrapper"
if ! "$RECORDER" app replay "$recording" --build "$native_wrapper" --json > "$LAB/replay.json"; then
  jq . "$LAB/replay.json"
  cat "$native_log" >&2
  exit 1
fi
expected=$(wc -l < "$ROOT/work-item-legacy-working-pr-input.jsonl")
jq -e --argjson total "$expected" '.total == $total and .passed == .total and .fallback.cases == 0' \
  "$LAB/replay.json" >/dev/null
# Selection never writes, except a custom-integration open PR, which stores its working PR on the card.
psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -c \
  "SELECT bool_and(revision = 1) FROM work_items WHERE id IN ('d5000000-0000-4000-8000-000000000031', 'd5000000-0000-4000-8000-000000000041', 'd5000000-0000-4000-8000-000000000051')" | grep -qx t
# The custom open PR's revision advances by one; the closed PR keeps its fixture revision.
psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -c \
  "SELECT (SELECT revision FROM work_items WHERE id = 'd5000000-0000-4000-8000-000000000061') = 2 AND (SELECT revision FROM work_items WHERE id = 'd5000000-0000-4000-8000-000000000071') = 1" | grep -qx t
printf 'Legacy working pull request selection matched; native dry-run wrote only the custom-integration open PR.\n'
