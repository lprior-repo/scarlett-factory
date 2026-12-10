#!/usr/bin/env bash
# Private oracle for the Factory work-item starter-count GET; loopback + disposable DB only.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2; exit 2; fi
port=${SCARLETT_PARITY_PORT:-4128}
expected_db=postgres://factory:factory@127.0.0.1:${PGPORT:-54339}/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Refusing: exact disposable parity DB opt-in and URL are required.\n' >&2; exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Run only in an isolated loopback namespace.\n' >&2; exit 2; }
done </proc/net/dev
for tool in ss psql curl jq realpath; do command -v "$tool" >/dev/null || { printf 'Missing %s\n' "$tool" >&2; exit 2; }; done
if ss -Hln "sport = :$port" | grep -q .; then printf 'TCP port %s is occupied.\n' "$port" >&2; exit 2; fi
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1"); recorder=$(realpath -e -- "$2"); candidate=$(realpath -e -- "$3")
root=$(mktemp -d "${TMPDIR:-/tmp}/work-item-starters-oracle.XXXXXX")
for env_file in "$lab"/.env*; do
  [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { printf 'Refusing: original lab contains a runtime env file.\n' >&2; exit 2; }
done
mkdir -p "$root/home"
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=work-item-starters-private-oracle HOME="$root/home"
export PORT=$port HOST=127.0.0.1
unset FACTORY_API_KEY FACTORY_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
url=http://127.0.0.1:$port
project=d5000000-0000-4000-8000-000000000001
base="$url/web/factory/projects/$project/work-items/starters"
printf 'Private work-item starters oracle: %s\n' "$root"

# Warm the installed schema before loading the dedicated starter projects.
cd "$lab"
env -i PATH="$PATH" HOME="$HOME" PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY="$FACTORY_CREDENTIAL_ENCRYPTION_KEY" FACTORY_STATE_SECRET="$FACTORY_STATE_SECRET" PORT=$port HOST=127.0.0.1 setsid env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev >"$root/original.log" 2>&1 &
server=$!
stop_server() { kill -TERM -- "-$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; }
trap stop_server EXIT
ready=no
for ((attempt=0; attempt<100; attempt++)); do
  if curl -fsS --max-time 2 "$url/health" >/dev/null 2>&1; then ready=yes; break; fi
  kill -0 "$server" || { cat "$root/original.log" >&2; exit 1; }
  sleep .2
done
[[ $ready == yes ]] || { cat "$root/original.log" >&2; printf 'Original did not become ready.\n' >&2; exit 1; }
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/work-item-starters-fixtures.sh"; work_item_starters_fixtures_sql)
empty="$url/web/factory/projects/d5000000-0000-4000-8000-000000000004/work-items/starters"
upper=D5000000-0000-4000-8000-000000000001
# Uppercase scope is a distinct text scope for board rows; start each side with none of its boards.
clear_upper() {
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -c "DELETE FROM factory_board_phases WHERE factory_project_id='$upper'; DELETE FROM factory_boards WHERE factory_project_id='$upper'; DELETE FROM factory_board_definition_versions WHERE factory_project_id='$upper';"
}
board_delta() { psql "$DATABASE_URL" -Xq -At -v ON_ERROR_STOP=1 -v scope="$upper" -f "$source_dir/sql/work-item-starters-board-delta.sql"; }
clear_upper
curl -fsS --max-time 5 "$empty" >"$root/empty.json"
jq -e '. == {failed:0,changesRequested:0,review:{count:0},undecided:0,untriaged:0,unplannedBugs:0,stale:0}' "$root/empty.json" >/dev/null
curl -fsS --max-time 5 "$base" >"$root/oracle.json"
curl -fsS --max-time 5 "$base?limit=1&cursor=ignored&board=missing" >"$root/ignored-query.json"
cmp -- "$root/oracle.json" "$root/ignored-query.json"
oldest=$(psql "$DATABASE_URL" -XAqt -v ON_ERROR_STOP=1 -c "
  SELECT to_char((metadata->>'sourceCreatedAt')::timestamptz AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')
  FROM factory_work_item_sources WHERE id='d5300000-0000-4000-8000-000000000002'")
jq -e --arg oldest "$oldest" '. == {failed:1,changesRequested:1,review:{count:3,oldestOpenedAt:$oldest},undecided:1,untriaged:6,unplannedBugs:1,stale:1,sweep:{area:"Aardvark",count:1}}' "$root/oracle.json" >/dev/null
for entry in 'd5000000-0000-4000-8000-000000000099:404' 'not-a-uuid:404' 'd5000000-0000-4000-8000-000000000007:404'; do
  id=${entry%:*}; expected=${entry##*:}
  status=$(curl -sS --max-time 5 -o "$root/error-$id.json" -w '%{http_code}' "$url/web/factory/projects/$id/work-items/starters")
  [[ $status == "$expected" ]] || { printf 'Project %s returned HTTP %s, expected %s.\n' "$id" "$status" "$expected" >&2; exit 1; }
done
stop_server
trap - EXIT
native="$root/run-native-only"
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native"
chmod +x "$native"
inputs="$source_dir/work-item-starters-replay-inputs.jsonl"
# Capture original bodies only after fixtures are stable; no provider calls or dispatcher actions occur.
env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY="$FACTORY_CREDENTIAL_ENCRYPTION_KEY" FACTORY_STATE_SECRET="$FACTORY_STATE_SECRET" PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory PORT=$port HOST=127.0.0.1 "$recorder" app record "$root" --name work-item-starters --http --no-traps --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
board_delta >"$root/original-board-delta.txt"
"$recorder" app replay "$root" --build "$native" --json >"$root/replay.json" || { cat "$root/replay.json"; exit 1; }
count=$(wc -l <"$inputs")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$root/replay.json" >/dev/null

# Keep property order honest as well as the JSON value.
clear_upper
setsid env PORT="$port" HOST=127.0.0.1 "$native" >"$root/native.log" 2>&1 &
server=$!
trap stop_server EXIT
for ((attempt=0; attempt<100; attempt++)); do
  if curl -fsS --max-time 2 "$url/health" >/dev/null 2>&1; then break; fi
  kill -0 "$server" || { cat "$root/native.log" >&2; exit 1; }
  sleep .2
done
curl -fsS --max-time 5 "$base" >"$root/native.json"
cmp -- "$root/oracle.json" "$root/native.json"
# Two racing first loads of the uppercase scope must both answer and seed one board set.
upper_url="$url/web/factory/projects/$upper/work-items/starters"
curl -fsS --max-time 5 "$upper_url" >"$root/upper-a.json" & first=$!
curl -fsS --max-time 5 "$upper_url" >"$root/upper-b.json" & second=$!
wait "$first" "$second"
cmp -- "$root/upper-a.json" "$root/upper-b.json"
jq -e '. == {failed:0,changesRequested:0,review:{count:0},undecided:0,untriaged:0,unplannedBugs:0,stale:0}' "$root/upper-a.json" >/dev/null
board_delta >"$root/native-board-delta.txt"
cmp -- "$root/original-board-delta.txt" "$root/native-board-delta.txt"
curl -fsS --max-time 5 "$empty" >"$root/empty-native.json"
cmp -- "$root/empty.json" "$root/empty-native.json"
printf 'PASS: %s exact starter responses, native-only with Node off PATH. %s\n' "$count" "$root"
