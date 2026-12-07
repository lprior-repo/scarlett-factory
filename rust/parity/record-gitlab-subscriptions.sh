#!/usr/bin/env bash
# Record the original GitLab merge-request subscription-read route against synthetic rows.
set -euo pipefail
if (($# != 2)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
    printf 'Usage: %s ISOLATED_LAB RUST_ANYTHING (disposable parity DB only)\n' "${0##*/}"
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the GitLab subscriptions replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { printf 'Refusing lab runtime env file.\n' >&2; exit 2; }
done
proof=$(mktemp -d "$lab/gitlab-subscriptions-replay.XXXXXX")
printf 'GitLab subscriptions replay: %s\n' "$proof"
port=43972
base=http://127.0.0.1:43972
project=ea100000-0000-4000-8000-000000000001
session=f9000000-0000-4000-8000-000000000001
thread=fb000000-0000-4000-8000-000000000001
resource=f8000000-0000-4000-8000-000000000001
export TZ=UTC PGOPTIONS='-c timezone=UTC' MASTRA_TELEMETRY_DISABLED=1
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=gitlab-subscriptions-parity
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
export GITLAB_ACCESS_TOKEN=synthetic-gitlab-subscriptions-token GITLAB_BASE_URL=http://127.0.0.1:43973
export GITLAB_ACCESS_TOKEN_TYPE=personal
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
setsid_bin=$(command -v setsid)
app_pid=
stop_group() {
    local pid=$1
    [[ -n $pid ]] || return 0
    kill -TERM -- "-$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
}
cleanup() {
    stop_group "$app_pid"
}
trap cleanup EXIT
clean=(env -i "PATH=$PATH" "HOME=$HOME" "TMPDIR=${TMPDIR:-/tmp}" LANG=C.UTF-8 TZ=UTC
    "DATABASE_URL=$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
    PGOPTIONS='-c timezone=UTC' MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1
    FACTORY_CREDENTIAL_ENCRYPTION_KEY="$FACTORY_CREDENTIAL_ENCRYPTION_KEY"
    FACTORY_STATE_SECRET="$FACTORY_STATE_SECRET" HOST=127.0.0.1 PORT="$port"
    GITLAB_ACCESS_TOKEN="$GITLAB_ACCESS_TOKEN" GITLAB_BASE_URL="$GITLAB_BASE_URL"
    GITLAB_ACCESS_TOKEN_TYPE=personal SCARLETT_PARITY_LOCAL_GITLAB_STATUS=yes)
start_original() {
    setsid "${clean[@]}" npm --prefix "$lab" run dev >"$proof/original.log" 2>&1 &
    app_pid=$!
    for ((attempt=0; attempt<150; attempt++)); do
        if curl --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$app_pid" 2>/dev/null || break
        sleep .1
    done
    cat "$proof/original.log" >&2
    return 1
}

# Insert synthetic subscription rows for the happy-path case.
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
    -v session="$session" -v thread="$thread" -v resource="$resource" <<'SQL'
BEGIN;
INSERT INTO integration_subscriptions
  (id, integration_id, org_id, session_id, thread_id, status, data, created_at, updated_at)
VALUES
  ('f0000000-0000-4000-8000-000000000001', 'gitlab', 'local', :'session', :'thread',
   'subscribed', '{"host":"gitlab.example","projectPath":"acme/alpha","changeRequestId":"42"}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('f0000000-0000-4000-8000-000000000002', 'gitlab', 'local', :'resource', :'thread',
   'subscribed', '{"host":"gitlab.example","projectPath":"acme/beta","changeRequestId":"99"}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
COMMIT;
SQL

start_original
stop_group "$app_pid"
app_pid=

# Happy path: session-scoped subscriptions.
happy_inputs=$proof/happy-inputs.jsonl
jq -nc --arg session "$session" --arg thread "$thread" \
    '{name:"subscriptions-session",method:"GET",path:("/web/gitlab/subscriptions?sessionId="+$session+"&threadId="+$thread)}' > "$happy_inputs"
recording=$proof/recording
mkdir "$recording"
"${clean[@]}" "$recorder" app record "$recording" --name gitlab-subscriptions --http --no-traps \
    --port "$port" --inputs "$happy_inputs" --ready 'GET /health' --ready-timeout 30 --json -- \
    npm --prefix "$lab" run dev >"$proof/record.json"
jq -e '.cases == 1 and (.recorded | length == 1)' "$proof/record.json" >/dev/null
case_dir=$(jq -er '.dir' "$proof/record.json")
happy_body="$case_dir/subscriptions-session.body"
jq -e '.subscriptions | length == 1 and .[0].id == "f0000000-0000-4000-8000-000000000001"' "$happy_body" >/dev/null || { echo 'Happy path response differed.' >&2; exit 1; }
"$recorder" app replay "$recording"
jq -e '.subscriptions | length == 1 and .[0].id == "f0000000-0000-4000-8000-000000000001"' "$happy_body" >/dev/null || { echo 'Replayed happy path response differed.' >&2; exit 1; }

# Store error: drop the subscriptions table.
store_proof=$proof/store-error
mkdir "$store_proof"
sql -c "BEGIN;"
sql -c "DROP TABLE integration_subscriptions;"
sql -c "CREATE TABLE integration_subscriptions (dummy TEXT);"
sql -c "COMMIT;"
store_inputs=$store_proof/inputs.jsonl
jq -nc --arg session "$session" --arg thread "$thread" \
    '{name:"subscriptions-store-error",method:"GET",path:("/web/gitlab/subscriptions?sessionId="+$session+"&threadId="+$thread)}' > "$store_inputs"
store_recording=$store_proof/recording
mkdir "$store_recording"
"${clean[@]}" "$recorder" app record "$store_recording" --name gitlab-subscriptions-store-error --http --no-traps \
    --port "$port" --inputs "$store_inputs" --ready 'GET /health' --ready-timeout 30 --json -- \
    npm --prefix "$lab" run dev >"$store_proof/record.json"
jq -e '.cases == 1 and (.recorded | length == 1)' "$store_proof/record.json" >/dev/null
store_case_dir=$(jq -er '.dir' "$store_proof/record.json")
store_body="$store_case_dir/subscriptions-store-error.body"
jq -e '. == {error:"internal_error"}' "$store_body" >/dev/null || { echo 'Store error response differed.' >&2; exit 1; }
"$recorder" app replay "$store_recording"
jq -e '. == {error:"internal_error"}' "$store_body" >/dev/null || { echo 'Replayed store error response differed.' >&2; exit 1; }

# Restore table for malformed row test.
sql -c "BEGIN;"
sql -c "DROP TABLE integration_subscriptions;"
sql -c "CREATE TABLE integration_subscriptions (id TEXT PRIMARY KEY, integration_id TEXT NOT NULL, org_id TEXT NOT NULL, session_id TEXT, resource_id TEXT, thread_id TEXT, status TEXT, data JSONB, created_at TIMESTAMPTZ, updated_at TIMESTAMPTZ);"
sql -c "INSERT INTO integration_subscriptions (id, integration_id, org_id, session_id, thread_id, status, data, created_at, updated_at) VALUES ('f1000000-0000-4000-8000-000000000001', 'gitlab', 'local', $session, $thread, 'subscribed', null, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');" -v session="$session" -v thread="$thread"
sql -c "COMMIT;"

# Malformed row: data is null, causing projection error.
malformed_proof=$proof/malformed
mkdir "$malformed_proof"
malformed_inputs=$malformed_proof/inputs.jsonl
jq -nc --arg session "$session" --arg thread "$thread" \
    '{name:"subscriptions-malformed",method:"GET",path:("/web/gitlab/subscriptions?sessionId="+$session+"&threadId="+$thread)}' > "$malformed_inputs"
malformed_recording=$malformed_proof/recording
mkdir "$malformed_recording"
"${clean[@]}" "$recorder" app record "$malformed_recording" --name gitlab-subscriptions-malformed --http --no-traps \
    --port "$port" --inputs "$malformed_inputs" --ready 'GET /health' --ready-timeout 30 --json -- \
    npm --prefix "$lab" run dev >"$malformed_proof/record.json"
jq -e '.cases == 1 and (.recorded | length == 1)' "$malformed_proof/record.json" >/dev/null
malformed_case_dir=$(jq -er '.dir' "$malformed_proof/record.json")
malformed_body="$malformed_case_dir/subscriptions-malformed.body"
jq -e '. == {error:"internal_error"}' "$malformed_body" >/dev/null || { echo 'Malformed row response differed.' >&2; exit 1; }
"$recorder" app replay "$malformed_recording"
jq -e '. == {error:"internal_error"}' "$malformed_body" >/dev/null || { echo 'Replayed malformed row response differed.' >&2; exit 1; }

printf 'PASS: original GitLab subscriptions happy path, store error, and malformed row recordings verified. %s\n' "$proof"