#!/usr/bin/env bash
# Compare database-only rejection and validation branches of user-session mutations.
set -euo pipefail
if (($# != 3)); then
  printf 'Usage: %s ORIGINAL_LAB RECORDER NATIVE_CANDIDATE\n' "$0" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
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
root=$(mktemp -d "$lab/session-mutations.XXXXXX")
mkdir -p "$root/home"
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_COLD_SESSIONS=yes SCARLETT_PARITY_SOURCE_CONTROL=github
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=session-mutations-private HOME="$root/home" MASTRA_TELEMETRY_DISABLED=1
unset GH_TOKEN GITHUB_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN FACTORY_API_KEY FACTORY_ACCESS_TOKEN
unset OPENAI_API_KEY ANTHROPIC_API_KEY
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
make_inputs() {
  local out=$1
  : >"$out"
  add() { jq -cn --arg name "$1" --arg method "$2" --arg path "$3" --arg body "$4" \
    '{name:$name,method:$method,path:$path,body:$body,headers:{"Content-Type":"application/json",accept:"application/json"}}' >>"$out"; }
  local base=/web/user-sessions
  add owner-invalid-json POST "$base/parity-title-main/owner" '{'
  add owner-invalid-id POST "$base/parity-title-main/owner" '{"expectedOwnerId":"  "}'
  add owner-not-found POST "$base/parity-title-missing/owner" '{"expectedOwnerId":"peer-user"}'
  add owner-denied-run-bound POST "$base/parity-title-other-user/owner" '{"expectedOwnerId":"peer-user"}'
  add delete-foreign-user DELETE "$base/parity-title-other-user" ''
  add delete-foreign-org DELETE "$base/parity-title-other-org" ''
  add delete-missing DELETE "$base/parity-title-missing" ''
  add visibility-invalid-json PUT "$base/parity-title-main/visibility" '{'
  add visibility-invalid-value PUT "$base/parity-title-main/visibility" '{"visibility":"private-ish"}'
  add visibility-foreign-user PUT "$base/parity-title-other-user/visibility" '{"visibility":"private"}'
  add visibility-foreign-org PUT "$base/parity-title-other-org/visibility" '{"visibility":"private"}'
  add visibility-missing PUT "$base/parity-title-missing/visibility" '{"visibility":"private"}'
  add visibility-denied-run-bound PUT "$base/parity-title-main/visibility" '{"visibility":"private"}'
}
make_inputs "$root/inputs.jsonl"
load_fixtures() {
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-rows-fixtures.sql"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-title-fixtures.sql"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-mutation-fixtures.sql"
}
snapshot() {
  pg <<'SQL'
SELECT to_jsonb(s) FROM source_control_sessions s
WHERE s.session_id IN ('parity-title-main','parity-title-other-user','parity-title-other-org') ORDER BY s.session_id;
SELECT to_jsonb(r) FROM factory_run_bindings r
WHERE r.id BETWEEN '76600000-0000-4000-8000-000000000001' AND '76600000-0000-4000-8000-000000000004' ORDER BY r.id;
SQL
}
load_fixtures
snapshot >"$root/before.tsv"
PORT=4137 "$recorder" app record "$root" --name session-mutations --http --no-traps \
  --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- \
  npm --prefix "$lab" run dev
snapshot >"$root/original-after.tsv"
cmp -- "$root/before.tsv" "$root/original-after.tsv"
http="$root/rust/app-cases/http"
assert_case() {
  local name=$1 status=$2 body=$3
  grep -Fxq "status = $status" "$http/$name.toml"
  [[ $(<"$http/$name.body") == "$body" ]]
}
assert_case owner-invalid-json 400 '{"error":"Invalid JSON body"}'
assert_case owner-invalid-id 400 '{"error":"Invalid expectedOwnerId"}'
assert_case owner-not-found 404 '{"error":"Session not found"}'
assert_case owner-denied-run-bound 409 '{"error":"Only user sessions can change owner"}'
assert_case delete-foreign-user 404 '{"error":"Session not found"}'
assert_case delete-foreign-org 404 '{"error":"Session not found"}'
assert_case delete-missing 404 '{"error":"Session not found"}'
assert_case visibility-invalid-json 400 "{\"error\":\"visibility must be 'private' or 'org'\"}"
assert_case visibility-invalid-value 400 "{\"error\":\"visibility must be 'private' or 'org'\"}"
assert_case visibility-foreign-user 404 '{"error":"Session not found"}'
assert_case visibility-foreign-org 404 '{"error":"Session not found"}'
assert_case visibility-missing 404 '{"error":"Session not found"}'
assert_case visibility-denied-run-bound 409 '{"error":"Only user sessions can change visibility"}'
wrapper="$root/native-only"
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_COLD_SESSIONS=yes\nexec %q "$@"\n' "$candidate" >"$wrapper"
chmod +x "$wrapper"
load_fixtures
report="$root/replay.json"
"$recorder" app replay "$root" --build "$wrapper" --json >"$report" || { cat -- "$report"; exit 1; }
jq -e --argjson count "$(wc -l <"$root/inputs.jsonl")" \
  '.passed == $count and .total == $count and .fallback.names == []' "$report" >/dev/null
snapshot >"$root/native-after.tsv"
cmp -- "$root/before.tsv" "$root/native-after.tsv"
printf 'PASS: exact original/native-only responses for 13 user-session mutation validation, not-found, and ownership-denied requests; state unchanged. Replay directory: %s\n' "$root"
