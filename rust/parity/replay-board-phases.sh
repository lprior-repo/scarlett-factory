#!/usr/bin/env bash
# Private board-phases oracle; run only in a loopback-only disposable parity lab.
set -euo pipefail
if (($# != 3)); then echo "usage: $0 LAB RUST_ANYTHING FRONT_DOOR" >&2; exit 2; fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  echo 'Refusing: exact disposable parity DB opt-in and URL are required.' >&2; exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  if [[ ${interface//[[:space:]]/} != lo ]]; then
    echo 'Refusing: replay must run in a namespace with loopback as its only interface.' >&2; exit 2
  fi
done </proc/net/dev
for tool in ss psql curl jq realpath; do command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 2; }; done
if ss -Hln 'sport = :4128' | grep -q .; then echo 'Refusing: TCP port 4128 is already occupied.' >&2; exit 2; fi
lab=$(realpath -e -- "$1"); recorder=$(realpath -e -- "$2"); candidate=$(realpath -e -- "$3")
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
recording=$(mktemp -d "$lab/board-phases-oracle.XXXXXX")
for env_file in "$lab"/.env*; do
  [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { echo 'Refusing: original lab contains a runtime env file.' >&2; exit 2; }
done
native=$recording/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native"
chmod +x "$native"
mkdir -p "$recording/home"
export PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=board-phases-private-oracle
export HOME="$recording/home"
export PORT=4128 HOST=127.0.0.1
unset FACTORY_API_KEY FACTORY_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
echo "Private board phases recording: $recording"
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/board-phases-fixtures.sql"
env -i PATH="$PATH" HOME="$HOME" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY="$FACTORY_CREDENTIAL_ENCRYPTION_KEY" FACTORY_STATE_SECRET="$FACTORY_STATE_SECRET" PORT=4128 HOST=127.0.0.1 setsid npm --prefix "$lab" run dev >"$recording/original.log" 2>&1 &
server=$!
stop_server() { kill -TERM -- "-$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; }
trap stop_server EXIT
for ((attempt=0; attempt<100; attempt++)); do
  if curl -fsS --max-time 2 http://127.0.0.1:4128/health >/dev/null 2>&1; then break; fi
  kill -0 "$server" || { cat "$recording/original.log" >&2; exit 1; }
  sleep .2
done
listener=$(ss -Hln 'sport = :4128')
[[ -n $listener ]] || { cat "$recording/original.log" >&2; echo 'Original failed to bind TCP port 4128.' >&2; exit 1; }
base=http://127.0.0.1:4128/web/factory/projects/e3300000-0000-4000-8000-000000000001/boards/oracle/phases
curl -fsS --max-time 5 "$base" >"$recording/default.json"
jq -e '[.phases[].phase] == ["todo","doing","done"] and [.phases[].total] == [2,2,1] and .matchingTotal == 4 and .boardTotal == 4 and .phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000002" and .phases[1].cards[0].id == "e3320000-0000-4000-8000-000000000003" and [.related[].id] == ["e3320000-0000-4000-8000-000000000005"] and .relatedTotal == 1' "$recording/default.json"
curl -fsS --max-time 5 "$base?cursor=synthetic-unbound" >"$recording/cursor-ignored.json"
diff -u <(jq -S . "$recording/default.json") <(jq -S . "$recording/cursor-ignored.json")
curl -fsS --max-time 5 "$base?limit=1" >"$recording/limit-one.json"
jq -e '[.phases[].total] == [2,2,1] and ([.phases[].cards | length] == [1,1,1]) and .matchingTotal == 4 and .boardTotal == 4' "$recording/limit-one.json"
curl -fsS --max-time 5 "$base?window=todo%3A1&window=doing%3A1&limit=2&item=e3320000-0000-4000-8000-000000000001" >"$recording/window-item.json"
jq -e '[.phases[].total] == [2,2,1] and ([.phases[].cards | length] == [1,1,1]) and .item.id == "e3320000-0000-4000-8000-000000000001" and [.item.places[].phase] == ["todo","doing"] and [.item.places[].position] == [1,1] and .matchingTotal == 4' "$recording/window-item.json"
curl -fsS --max-time 5 "$base?sort=created-oldest&limit=1" >"$recording/oldest.json"
jq -e '.phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000001" and .phases[1].cards[0].id == "e3320000-0000-4000-8000-000000000001"' "$recording/oldest.json"
curl -fsS --max-time 5 "$base?sort=created-newest&limit=1" >"$recording/newest.json"
jq -e '.phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000002" and .phases[1].cards[0].id == "e3320000-0000-4000-8000-000000000003"' "$recording/newest.json"
curl -fsS --max-time 5 "$base?sort=recent-mine&limit=1" >"$recording/recent-mine.json"
jq -e '.phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000001"' "$recording/recent-mine.json"
etag=$(curl -sS -D - -o /dev/null "$base" | awk 'BEGIN{IGNORECASE=1} /^ETag:/ {sub("\\r$", ""); print $2}')
[[ -n $etag ]] || { echo 'Original did not return an ETag.' >&2; exit 1; }
body_etag=$(curl -sS -D - -o "$recording/cards.json" "$base?cards=true" | awk 'BEGIN{IGNORECASE=1} /^ETag:/ {sub("\\r$", ""); print $2}')
[[ -n $body_etag && $body_etag == *'.bodies"' ]] || { echo 'cards=true did not return the named-body ETag variant.' >&2; exit 1; }
jq -e '(.workItems | length == 5) and (.workItems[-1].id == .related[0].id and .workItems[-1].version == .related[0].version)' "$recording/cards.json"
jq -nc --arg etag "$etag" \
  '{name:"phase-same-view-etag-304",method:"GET",path:"/web/factory/projects/e3300000-0000-4000-8000-000000000001/boards/oracle/phases",headers:{"If-None-Match":$etag}}' \
  >>"$recording/dynamic-inputs.jsonl"
jq -nc --arg etag "$etag" \
  '{name:"phase-different-view-etag-200",method:"GET",path:"/web/factory/projects/e3300000-0000-4000-8000-000000000001/boards/oracle/phases?sort=created-oldest",headers:{"If-None-Match":$etag}}' \
  >>"$recording/dynamic-inputs.jsonl"
jq -nc --arg etag "$body_etag" \
  '{name:"phase-cards-etag-304",method:"GET",path:"/web/factory/projects/e3300000-0000-4000-8000-000000000001/boards/oracle/phases?cards=true",headers:{"If-None-Match":$etag}}' \
  >>"$recording/dynamic-inputs.jsonl"
status=$(curl -sS -o /dev/null -w '%{http_code}' -H "If-None-Match: $etag" "$base")
[[ $status == 304 ]] || { echo "same-view If-None-Match returned $status, expected 304" >&2; exit 1; }
status=$(curl -sS -o "$recording/sort-changed.json" -w '%{http_code}' -H "If-None-Match: $etag" "$base?sort=created-oldest")
[[ $status == 200 ]] || { echo "different-view If-None-Match returned $status, expected 200" >&2; exit 1; }
changed_etag=$(curl -sS -D - -o /dev/null -H "If-None-Match: $etag" "$base?sort=created-oldest" | awk 'BEGIN{IGNORECASE=1} /^ETag:/ {sub("\\r$", ""); print $2}')
[[ -n $changed_etag && $changed_etag != "$etag" ]] || { echo 'ETag was not bound to the query view.' >&2; exit 1; }
for path in '?sort=earliest' '?window=todo%3A0' '?item=not-a-uuid' '?cards=false'; do
  status=$(curl -sS -o /dev/null -w '%{http_code}' "$base$path")
  [[ $status == 400 ]] || { echo "invalid phase query $path returned $status, expected 400" >&2; exit 1; }
done
status=$(curl -sS -o /dev/null -w '%{http_code}' "${base%/oracle/phases}/missing/phases")
[[ $status == 404 ]] || { echo "unknown board returned $status, expected 404" >&2; exit 1; }
status=$(curl -sS -o /dev/null -w '%{http_code}' http://127.0.0.1:4128/web/factory/projects/e3300000-0000-4000-8000-000000000099/boards/oracle/phases)
[[ $status == 404 ]] || { echo "unknown project returned $status, expected 404" >&2; exit 1; }
stop_server
trap - EXIT
cat "$source_dir/board-phases-inputs.jsonl" "$recording/dynamic-inputs.jsonl" >"$recording/all-inputs.jsonl"
env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY="$FACTORY_CREDENTIAL_ENCRYPTION_KEY" FACTORY_STATE_SECRET="$FACTORY_STATE_SECRET" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory PORT=4128 HOST=127.0.0.1 "$recorder" app record "$recording" --name board-phases --http --no-traps --inputs "$recording/all-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- npm --prefix "$lab" run dev
"$recorder" app replay "$recording" --build "$native" --json >"$recording/replay.json" || { cat "$recording/replay.json"; exit 1; }
jq -e '.passed == 18 and .total == 18 and .fallback.names == []' "$recording/replay.json"
printf 'PASS: 18 exact board phase recordings, zero fallback with Node off PATH. %s\n' "$recording"
