#!/usr/bin/env bash
# Compare the original's sandbox recreate answers for local and foreign sessions, and prove the
# native-only candidate answers the same without delegating. Sandbox start stays with the original.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
  printf 'Usage: %s ORIGINAL_LAB RECORDER NATIVE_CANDIDATE\n' "$0" >&2
  exit 2
fi
db_port=${SCARLETT_PARITY_DB_PORT:-54339}
original_port=${SCARLETT_PARITY_ORIGINAL_PORT:-4137}
expected_db=postgres://factory:factory@127.0.0.1:$db_port/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Use the disposable Scarlett parity database.\n' >&2
  exit 2
fi
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
[[ -x $lab/node_modules/.bin/mastra ]] || { printf 'Installed original lab dependencies missing.\n' >&2; exit 2; }
for env_file in "$lab"/.env "$lab"/.env.local; do
  [[ ! -e $env_file ]] || { printf 'Refusing a lab with credential files: %s\n' "$env_file" >&2; exit 2; }
done
root=$(mktemp -d "${TMPDIR:-/tmp}/session-sandbox.XXXXXX")
mkdir -p "$root/home"
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=$db_port PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_COLD_SESSIONS=yes SCARLETT_PARITY_SOURCE_CONTROL=github
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=session-sandbox-private HOME="$root/home" MASTRA_TELEMETRY_DISABLED=1
unset GH_TOKEN GITHUB_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN FACTORY_API_KEY FACTORY_ACCESS_TOKEN
unset OPENAI_API_KEY ANTHROPIC_API_KEY
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
make_inputs() {
  local out=$1 base=/web/user-sessions
  : >"$out"
  add() { jq -cn --arg name "$1" --arg method "$2" --arg path "$3" --arg body "$4" --arg host "${5:-127.0.0.1}" \
    '{name:$name,method:$method,path:$path,body:$body,headers:{"Content-Type":"application/json",accept:"application/json",host:$host}}' >>"$out"; }
  add recreate-local-owner POST "$base/parity-title-main/sandbox/recreate" ''
  add recreate-org-other-owner POST "$base/parity-title-org-other/sandbox/recreate" ''
  add recreate-private-foreign POST "$base/parity-title-other-user/sandbox/recreate" ''
  add recreate-foreign-org POST "$base/parity-title-other-org/sandbox/recreate" ''
  add recreate-missing POST "$base/parity-title-missing/sandbox/recreate" ''
  add recreate-wrong-method-get GET "$base/parity-title-main/sandbox/recreate" ''
  add recreate-wrong-method-delete DELETE "$base/parity-title-main/sandbox/recreate" ''
  add recreate-malformed-path POST "$base/%FF/sandbox/recreate" ''
}
load_fixtures() {
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-rows-fixtures.sql"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-title-fixtures.sql"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-mutation-fixtures.sql"
  # A private session owned by another user is answered 404 before any admin check.
  pg <<'SQL' >/dev/null
INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, title, visibility, created_at, updated_at)
SELECT gen_random_uuid(), 'parity-title-org-other', project_repository_id, factory_project_id, org_id, user_id, 'fixture/org-other', base_branch, title, 'org', created_at, updated_at
FROM source_control_sessions WHERE session_id = 'parity-title-other-user'
AND NOT EXISTS (SELECT 1 FROM source_control_sessions WHERE session_id = 'parity-title-org-other');
UPDATE source_control_sessions SET visibility = 'private' WHERE session_id = 'parity-title-other-user';
SQL
}
# Every row that names the local session, in any table, with clocks masked.
mention_state() {
  local sql
  sql=$(pg <<'SQL'
SELECT string_agg(format('SELECT %L AS tbl, t::text AS row FROM %I t WHERE t::text LIKE %L', table_name, table_name, '%parity-title-main%'), ' UNION ALL ' ORDER BY table_name)
FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE';
SQL
)
  pg -c "$sql" | sed -E 's/[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9:.]+(\+00(:00)?|Z)?/TS/g' | sort
}
make_inputs "$root/inputs.jsonl"
load_fixtures
mention_state >"$root/before.tsv"
PORT=$original_port "$recorder" app record "$root" --name session-sandbox --http --no-traps \
  --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- \
  env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
mention_state >"$root/original-after.tsv"
cmp -- "$root/before.tsv" "$root/original-after.tsv"
http="$root/rust/app-cases/http"
assert_case() {
  local name=$1 status=$2 body=$3
  grep -Fxq "status = $status" "$http/$name.toml"
  [[ $(<"$http/$name.body") == "$body" ]]
}
assert_case recreate-local-owner 503 '{"error":"Recreating sandboxes is not available on this server."}'
assert_case recreate-org-other-owner 503 '{"error":"Recreating sandboxes is not available on this server."}'
assert_case recreate-private-foreign 404 '{"error":"Session not found"}'
assert_case recreate-foreign-org 404 '{"error":"Session not found"}'
assert_case recreate-missing 404 '{"error":"Session not found"}'
wrapper="$root/native-only"
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_COLD_SESSIONS=yes\nexec %q "$@"\n' "$candidate" >"$wrapper"
chmod +x "$wrapper"
load_fixtures
mention_state >"$root/native-before.tsv"
report="$root/replay.json"
"$recorder" app replay "$root" --build "$wrapper" --json >"$report" || { cat -- "$report"; exit 1; }
jq -e --argjson count "$(wc -l <"$root/inputs.jsonl")" \
  '.passed == $count and .total == $count and .fallback.names == []' "$report" >/dev/null
mention_state | cmp -- - "$root/native-before.tsv"
printf 'PASS: exact original/native-only sandbox recreate answers for local, private, foreign-org, missing, wrong-method, and malformed-path requests (no delegation, state unchanged).\n'
