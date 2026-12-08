#!/usr/bin/env bash
# Cold local GET /session-activity over a board card whose `sessions` column is not a JSON object
# (direct SQL only; the API always writes an object). Each shape is recorded from the original and
# replayed against the native-only build; loopback + disposable DB only.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
  printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Use the disposable Scarlett database in a loopback-only namespace.\n' >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  [[ ${interface//[[:space:]]/} == lo ]] || {
    printf 'Run session activity shapes replay in a loopback-only network namespace.\n' >&2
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
recording_root=$(mktemp -d "$lab/session-activity-shapes-replay.XXXXXX")
printf 'Private session-activity shapes replay: %s\n' "$recording_root"
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_COLD_SESSIONS=yes SCARLETT_PARITY_SOURCE_CONTROL=github
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=session-activity-shapes-private-oracle
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN
unset FACTORY_API_KEY FACTORY_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
inputs="$source_dir/session-activity-shapes-inputs.jsonl"
count=$(wc -l <"$inputs")
native="$recording_root/native-only"
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native"
chmod +x "$native"

# Card 12 has an empty sessions map and an unattached source-control row in the fixtures; each
# shape replaces only its sessions column. Keys are the replay case directories.
shapes=(
  'array-object|[{"planning":{"sessionId":"scarlett-activity-12","threadId":"scarlett-activity-12"}}]'
  'array-empty|[]'
  'string|"scarlett-activity-12"'
  'number|5'
  'boolean|true'
  'null|null'
)

psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-rows-fixtures.sql"
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/session-activity-fixtures.sh"; session_activity_fixtures_sql)

for entry in "${shapes[@]}"; do
  label=${entry%%|*}
  literal=${entry#*|}
  recording="$recording_root/$label"
  mkdir -p "$recording/home"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -c \
    "UPDATE factory_board_items SET sessions = '$literal'::jsonb WHERE id = '76200000-0000-4000-8000-000000000012' AND factory_project_id = 'a1000000-0000-4000-8000-000000000012'"
  HOME="$recording/home" PORT=4127 "$recorder" app record "$recording" --name "session-activity-shape-$label" --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 \
    -- env HOME="$ORIGINAL_HOME" GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
  "$recorder" app replay "$recording" --build "$native" --json >"$recording/replay.json" || {
    cat -- "$recording/replay.json"
    exit 1
  }
  jq -e --argjson count "$count" '.passed == $count and .total == $count and .fallback.names == []' \
    "$recording/replay.json" >/dev/null || { cat -- "$recording/replay.json"; exit 1; }
done
printf 'PASS: %s session-activity shapes replay native-only exactly, %s HTTP cases each.\n' "${#shapes[@]}" "$count"
