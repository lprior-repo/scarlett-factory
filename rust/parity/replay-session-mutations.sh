#!/usr/bin/env bash
# Compare database-only rejection and validation branches of user-session mutations.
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
native_port=${SCARLETT_PARITY_NATIVE_PORT:-4138}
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
root=$(mktemp -d "${TMPDIR:-/tmp}/session-mutations.XXXXXX")
mkdir -p "$root/home"
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=$db_port PGUSER=factory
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
  add() { jq -cn --arg name "$1" --arg method "$2" --arg path "$3" --arg body "$4" --arg host "${5:-}" \
    '{name:$name,method:$method,path:$path,body:$body,headers:({"Content-Type":"application/json",accept:"application/json"} + (if $host == "" then {} else {host:$host} end))}' >>"$out"; }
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
  add owner-non-local POST "$base/parity-title-main/owner" '{"expectedOwnerId":"peer-user"}' factory.example.com
  add visibility-non-local PUT "$base/parity-title-main/visibility" '{"visibility":"private"}' factory.example.com
  add owner-wrong-method-get GET "$base/parity-title-main/owner" ''
  add owner-wrong-method-delete DELETE "$base/parity-title-main/owner" ''
  add owner-malformed-path POST "$base/%FF/owner" '{"expectedOwnerId":"peer-user"}'
  add visibility-wrong-method-get GET "$base/parity-title-main/visibility" ''
  add visibility-malformed-path PUT "$base/%FF/visibility" '{"visibility":"private"}'
  add delete-malformed-path DELETE "$base/%FF" ''
}
make_transfer_inputs() {
  local out=$1 base=/web/user-sessions
  : >"$out"
  add() { jq -cn --arg name "$1" --arg path "$base/parity-title-$2/owner" --arg owner "$3" \
    '{name:$name,method:"POST",path:$path,body:({expectedOwnerId:$owner}|tojson),headers:{"Content-Type":"application/json",accept:"application/json"}}' >>"$out"; }
  add owner-transfer transfer peer-user
  add owner-transfer-bare transfer-bare peer-user
}
make_inputs "$root/inputs.jsonl"
make_transfer_inputs "$root/transfer-inputs.jsonl"
load_fixtures() {
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-rows-fixtures.sql"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-title-fixtures.sql"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-mutation-fixtures.sql"
}
load_delete_fixtures() {
  load_fixtures
  # The board card holds a session reference that the original clears on delete.
  pg <<'SQL' >/dev/null
UPDATE factory_board_items SET sessions = sessions || '{"review":{"sessionId":"parity-title-main","threadId":"parity-title-main"}}'::jsonb WHERE id = '72100000-0000-4000-8000-000000000001';
INSERT INTO source_control_session_repositories (
  id, session_id, project_repository_id, branch, pushed_at, created_at, updated_at
)
SELECT '76600000-0000-4000-8000-000000000005', session_id, project_repository_id, branch,
  '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'
FROM source_control_sessions WHERE session_id = 'parity-title-main'
ON CONFLICT (session_id, project_repository_id) DO NOTHING;
SQL
}
snapshot() {
  pg <<'SQL'
SELECT to_jsonb(s) FROM source_control_sessions s
WHERE s.session_id IN ('parity-title-main','parity-title-other-user','parity-title-other-org') ORDER BY s.session_id;
SELECT to_jsonb(r) FROM factory_run_bindings r
WHERE r.id BETWEEN '76600000-0000-4000-8000-000000000001' AND '76600000-0000-4000-8000-000000000004' ORDER BY r.id;
SQL
}
# Owner-transfer effects, without per-run ids and clocks: the signal message's id and createdAt are
# generated at transfer time by both the original and the candidate.
transfer_state() {
  pg <<'SQL' | sed -E 's/"signal":\{"id":"[0-9a-f-]{36}"/"signal":{"id":"ID"/; s/"createdAt":"[^"]*"/"createdAt":"TS"/'
SELECT 'session', s.session_id, s.user_id, s.visibility FROM source_control_sessions s
WHERE s.session_id LIKE 'parity-title-transfer%' ORDER BY s.session_id;
SELECT 'audit', a.org_id, a.actor_id, a.actor_type, a.action, a.targets, a.metadata,
  a.factory_project_id, a.project_repository_id, a.context
FROM audit_events a WHERE a.action = 'factory.session.owner_transferred' ORDER BY a.targets::text;
SELECT 'message', m.thread_id, m."resourceId", m.role, m.type, m.content FROM mastra_messages m
WHERE m.thread_id LIKE 'parity-title-transfer%' ORDER BY m.thread_id, m.content;
SQL
}
# Every row that names the session, in any table, with clocks masked, so the DELETE effects are compared whole.
mention_state() {
  local sql
  sql=$(pg <<'SQL'
SELECT string_agg(format('SELECT %L AS tbl, t::text AS row FROM %I t WHERE t::text LIKE %L', table_name, table_name, '%parity-title-main%'), ' UNION ALL ' ORDER BY table_name)
FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE';
SQL
)
  pg -c "$sql" | sed -E 's/[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9:.]+(\+00(:00)?|Z)?/TS/g' | sort
}
normalize_session() { jq -S 'del(.session.updatedAt)'; }
load_fixtures
snapshot >"$root/before.tsv"
PORT=$original_port "$recorder" app record "$root" --name session-mutations --http --no-traps \
  --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 120 -- \
  env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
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
grep -Fxq "status = 200" "$http/owner-non-local.toml"
jq -e '.session.sessionId == "parity-title-main" and .session.userId == "local"' "$http/owner-non-local.body" >/dev/null
assert_case visibility-non-local 409 '{"error":"Only user sessions can change visibility"}'
wrapper="$root/native-only"
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_COLD_SESSIONS=yes\nexec %q "$@"\n' "$candidate" >"$wrapper"
chmod +x "$wrapper"
wait_native() {
  local _
  for _ in $(seq 1 150); do
    curl -fsS "http://127.0.0.1:$native_port/health" >/dev/null 2>&1 && return 0
    kill -0 "$native_server" 2>/dev/null || { cat -- "$root/native.log" >&2; return 1; }
    sleep 0.2
  done
  printf 'Native candidate never became healthy.\n' >&2
  return 1
}
native_owner() {
  curl -sS -o "$root/native-$1.body" -w '%{http_code}' -X POST \
    -H 'Content-Type: application/json' -H 'accept: application/json' \
    --data "{\"expectedOwnerId\":\"$3\"}" "http://127.0.0.1:$native_port/web/user-sessions/parity-title-$2/owner"
}
start_native() {
  env PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_COLD_SESSIONS=yes \
    PORT=$native_port "$candidate" >"$root/native.log" 2>&1 &
  native_server=$!
  trap 'kill -TERM "$native_server" 2>/dev/null || true' EXIT
  wait_native
}
stop_native() {
  kill -TERM "$native_server" 2>/dev/null || true
  wait "$native_server" 2>/dev/null || true
  trap - EXIT
}
native_delete() {
  local name=$1
  shift
  curl -sS -o "$root/native-$name.body" -w '%{http_code}' -X DELETE -H 'accept: application/json' "$@" \
    "http://127.0.0.1:$native_port/web/user-sessions/parity-title-main"
}
load_fixtures
report="$root/replay.json"
"$recorder" app replay "$root" --build "$wrapper" --json >"$report" || { cat -- "$report"; exit 1; }
jq -e --argjson count "$(wc -l <"$root/inputs.jsonl")" \
  '.passed == $count and .total == $count and .fallback.names == []' "$report" >/dev/null
snapshot >"$root/native-after.tsv"
cmp -- "$root/before.tsv" "$root/native-after.tsv"
# Successful transfers: the original runs them for real, so record on fresh fixtures in their own
# root (a second record replaces the saved cases of its root).
load_fixtures
troot=$(mktemp -d "$lab/session-transfer.XXXXXX")
mkdir -p "$troot/home"
thttp="$troot/rust/app-cases/http"
PORT=$original_port "$recorder" app record "$troot" --name session-transfer --http --no-traps \
  --inputs "$root/transfer-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- \
  env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
transfer_state >"$root/original-transfer-after.tsv"
grep -Fxq "status = 200" "$thttp/owner-transfer-bare.toml"
grep -Fxq "status = 200" "$thttp/owner-transfer.toml"
jq -e '.session.userId == "local"' "$thttp/owner-transfer-bare.body" >/dev/null
# The original audits each transfer and signals the threaded session (markOwnerChange).
[[ $(grep -c '^audit|' "$root/original-transfer-after.tsv") == 2 ]]
grep -q '^message|parity-title-transfer|' "$root/original-transfer-after.tsv"
load_fixtures
start_native
signal_status=$(native_owner transfer transfer peer-user)
bare_status=$(native_owner transfer-bare transfer-bare peer-user)
stop_native
transfer_state >"$root/native-transfer-after.tsv"
[[ $signal_status == 200 ]]
[[ $bare_status == 200 ]]
cmp -- <(normalize_session <"$thttp/owner-transfer.body") <(normalize_session <"$root/native-transfer.body")
cmp -- <(normalize_session <"$thttp/owner-transfer-bare.body") <(normalize_session <"$root/native-transfer-bare.body")
# Native end state is the original's after-state: both owner rows, both audits, and the threaded
# session's signal message.
sort "$root/native-transfer-after.tsv" | diff -u <(sort "$root/original-transfer-after.tsv") -
# The recorder runs each case twice and a removed session cannot answer the second DELETE, so each
# original DELETE is run directly here, against the same lab dev server the recorder uses.
original_delete() {
  local name=$1
  shift
  env PORT=$original_port npm --prefix "$lab" run dev >"$root/original-$name.log" 2>&1 &
  original_server=$!
  for _ in $(seq 1 60); do curl -fsS "http://127.0.0.1:$original_port/health" >/dev/null 2>&1 && break; sleep 1; done
  original_status=$(curl -sS -o "$root/original-$name.body" -w '%{http_code}' -X DELETE \
    -H 'accept: application/json' "$@" "http://127.0.0.1:$original_port/web/user-sessions/parity-title-main")
  kill -TERM "$original_server" 2>/dev/null || true
  pkill -TERM -f -- "$lab/node_modules/" 2>/dev/null || true
  pkill -TERM -f -- "$lab/.mastra/" 2>/dev/null || true
  wait "$original_server" 2>/dev/null || true
}
set_sandbox_fixture() {
  pg <<'SQL' >/dev/null
UPDATE source_control_sessions SET sandbox_id = 'parity-sandbox-main', sandbox_workdir = '/work' WHERE session_id = 'parity-title-main';
SQL
}
load_delete_fixtures
mention_state >"$root/delete-before.tsv"
original_delete delete-main -H 'host: factory.example.com'
[[ $original_status == 401 ]]
[[ $(<"$root/original-delete-main.body") == '{"error":"unauthorized","reason":"auth_required"}' ]]
mention_state >"$root/original-delete-after.tsv"
cmp -- "$root/delete-before.tsv" "$root/original-delete-after.tsv"
load_delete_fixtures
start_native
delete_status=$(native_delete delete-main -H 'host: factory.example.com')
stop_native
[[ $delete_status == 401 ]]
cmp -- "$root/original-delete-main.body" "$root/native-delete-main.body"
mention_state | cmp -- - "$root/delete-before.tsv"
# A non-loopback Host is refused before the handler even when a bearer carries the state secret.
load_delete_fixtures
original_delete delete-bearer -H 'host: factory.example.com' -H "authorization: Bearer $FACTORY_STATE_SECRET"
[[ $original_status == 401 ]]
[[ $(<"$root/original-delete-bearer.body") == '{"error":"unauthorized","reason":"auth_required"}' ]]
mention_state | cmp -- - "$root/delete-before.tsv"
load_delete_fixtures
start_native
delete_status=$(native_delete delete-bearer -H 'host: factory.example.com' -H "authorization: Bearer $FACTORY_STATE_SECRET")
stop_native
[[ $delete_status == 401 ]]
cmp -- "$root/original-delete-bearer.body" "$root/native-delete-bearer.body"
mention_state | cmp -- - "$root/delete-before.tsv"
# A local session with a sandbox id: the original destroys its cold sandbox by identity (a fresh
# process holds no process or directory to stop or remove), then deletes the row and board reference.
load_delete_fixtures
set_sandbox_fixture
mention_state >"$root/delete-sandbox-before.tsv"
[[ $(grep -c '^source_control_sessions|' "$root/delete-sandbox-before.tsv") == 1 ]]
[[ $(grep -c '^source_control_session_repositories|' "$root/delete-sandbox-before.tsv") == 1 ]]
grep -Fq 'parity-sandbox-main' "$root/delete-sandbox-before.tsv"
original_delete delete-sandbox -H 'host: 127.0.0.1'
[[ $original_status == 200 ]]
[[ $(<"$root/original-delete-sandbox.body") == '{"removed":true}' ]]
mention_state >"$root/original-delete-sandbox-after.tsv"
[[ $(grep -c '^source_control_sessions|' "$root/original-delete-sandbox-after.tsv") == 0 ]]
[[ $(grep -c '^source_control_session_repositories|' "$root/original-delete-sandbox-after.tsv") == 0 ]]
load_delete_fixtures
set_sandbox_fixture
start_native
delete_status=$(native_delete delete-sandbox -H 'host: 127.0.0.1')
stop_native
[[ $delete_status == 200 ]]
cmp -- "$root/original-delete-sandbox.body" "$root/native-delete-sandbox.body"
mention_state | cmp -- - "$root/original-delete-sandbox-after.tsv"
# Visibility changes move the session's threads: private moves its own and stamped threads to the
# owner, org moves them to the project. The original runs them for real, so record on fresh fixtures
# in their own root, then run the candidate on the same fixtures.
load_thread_move_fixtures() {
  load_fixtures
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-thread-move-fixtures.sql"
}
thread_move_state() {
  pg <<'SQL'
SELECT 'session', s.session_id, s.user_id, s.visibility FROM source_control_sessions s
WHERE s.session_id LIKE 'parity-move-%' ORDER BY s.session_id;
SELECT 'thread', t.id, t."resourceId", t.title, t.metadata::text FROM mastra_threads t
WHERE t.id LIKE 'parity-move-%' ORDER BY t.id;
SELECT 'message', m.id, m.thread_id, m."resourceId" FROM mastra_messages m
WHERE m.thread_id LIKE 'parity-move-%' ORDER BY m.id;
SQL
}
make_thread_move_inputs() {
  local out=$1 base=/web/user-sessions
  : >"$out"
  add() { jq -cn --arg name "$1" --arg path "$base/$2/visibility" --arg visibility "$3" \
    '{name:$name,method:"PUT",path:$path,body:({visibility:$visibility}|tojson),headers:{"Content-Type":"application/json",accept:"application/json"}}' >>"$out"; }
  add thread-move-private parity-move-main private
  add thread-move-org parity-move-org org
}
native_visibility() {
  curl -sS -o "$root/native-$1.body" -w '%{http_code}' -X PUT \
    -H 'Content-Type: application/json' -H 'accept: application/json' \
    --data "{\"visibility\":\"$3\"}" "http://127.0.0.1:$native_port/web/user-sessions/$2/visibility"
}
make_thread_move_inputs "$root/thread-move-inputs.jsonl"
mroot=$(mktemp -d "$lab/session-thread-move.XXXXXX")
mkdir -p "$mroot/home"
mhttp="$mroot/rust/app-cases/http"
load_thread_move_fixtures
thread_move_state >"$root/thread-move-before.tsv"
PORT=$original_port "$recorder" app record "$mroot" --name session-thread-move --http --no-traps \
  --inputs "$root/thread-move-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- \
  env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
thread_move_state >"$root/original-thread-move-after.tsv"
grep -Fxq "status = 200" "$mhttp/thread-move-private.toml"
grep -Fxq "status = 200" "$mhttp/thread-move-org.toml"
jq -e '.session.visibility == "private"' "$mhttp/thread-move-private.body" >/dev/null
jq -e '.session.visibility == "org"' "$mhttp/thread-move-org.body" >/dev/null
# Original effects: stamped project threads go to the owner and stamped owner threads go to the
# project; the peer-owned stamp and the unstamped decoys do not move.
grep -Fq 'thread|parity-move-main|local|' "$root/original-thread-move-after.tsv"
grep -Fq 'thread|parity-move-main-stamp|local|' "$root/original-thread-move-after.tsv"
grep -Fq 'thread|parity-move-main-peer|peer-user|' "$root/original-thread-move-after.tsv"
grep -Fq 'thread|parity-move-main-unstamped|a1000000-0000-4000-8000-000000000012|' "$root/original-thread-move-after.tsv"
grep -Fq 'thread|parity-move-org|a1000000-0000-4000-8000-000000000012|' "$root/original-thread-move-after.tsv"
grep -Fq 'thread|parity-move-org-stamp|a1000000-0000-4000-8000-000000000012|' "$root/original-thread-move-after.tsv"
grep -Fq 'thread|parity-move-org-peer|peer-user|' "$root/original-thread-move-after.tsv"
grep -Fq 'thread|parity-move-org-unstamped|local|' "$root/original-thread-move-after.tsv"
load_thread_move_fixtures
start_native
private_status=$(native_visibility thread-move-private parity-move-main private)
org_status=$(native_visibility thread-move-org parity-move-org org)
stop_native
thread_move_state >"$root/native-thread-move-after.tsv"
[[ $private_status == 200 ]]
[[ $org_status == 200 ]]
cmp -- <(normalize_session <"$mhttp/thread-move-private.body") <(normalize_session <"$root/native-thread-move-private.body")
cmp -- <(normalize_session <"$mhttp/thread-move-org.body") <(normalize_session <"$root/native-thread-move-org.body")
diff -u "$root/original-thread-move-after.tsv" "$root/native-thread-move-after.tsv"
printf 'PASS: exact original/native-only responses for user-session mutation validation, not-found, wrong-method, malformed-path, and non-local requests (state unchanged; a non-loopback DELETE, with or without the state-secret bearer, is refused with the original body by both); a loopback DELETE of a session with a sandbox id returns 200 and the same row and board-reference effects natively; owner transfers, thread-less and threaded, match the original responses, owner rows, audit events, and the threaded session signal message; visibility changes move the session threads between the project and the owner with the original responses and thread/message resources, leaving peer-owned and unstamped decoys in place. Replay directory: %s\n' "$root"
