#!/usr/bin/env bash
# Record the original GitLab merge-request subscription-read route against synthetic rows.
set -euo pipefail
if (($# != 2)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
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
mkdir -p -- "$proof/home" "$proof/tmp"
port=43972
base=http://127.0.0.1:43972
session=f9000000-0000-4000-8000-000000000001
thread=fb000000-0000-4000-8000-000000000001
resource=f8000000-0000-4000-8000-000000000001
project=ea100000-0000-4000-8000-000000000001
export TZ=UTC PGOPTIONS='-c timezone=UTC' MASTRA_TELEMETRY_DISABLED=1
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=gitlab-subscriptions-parity
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
export GITLAB_ACCESS_TOKEN=synthetic-gitlab-subscriptions-token GITLAB_BASE_URL=http://127.0.0.1:43973
export GITLAB_ACCESS_TOKEN_TYPE=personal
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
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
clean=(env -i "PATH=$PATH" "HOME=$proof/home" "TMPDIR=$proof/tmp" LANG=C.UTF-8 TZ=UTC
    "DATABASE_URL=$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
    PGOPTIONS='-c timezone=UTC' MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 MASTRA_AUTO_REFRESH_PROVIDERS=false
    FACTORY_CREDENTIAL_ENCRYPTION_KEY="$FACTORY_CREDENTIAL_ENCRYPTION_KEY"
    FACTORY_STATE_SECRET="$FACTORY_STATE_SECRET" HOST=127.0.0.1 PORT="$port"
    GITLAB_ACCESS_TOKEN="$GITLAB_ACCESS_TOKEN" GITLAB_BASE_URL="$GITLAB_BASE_URL"
    GITLAB_ACCESS_TOKEN_TYPE=personal SCARLETT_PARITY_LOCAL_GITLAB_STATUS=yes)
start_original() {
    setsid "${clean[@]}" npm --prefix "$lab" run dev >"$proof/original.log" 2>&1 &
    app_pid=$!
    for ((attempt=0; attempt<1200; attempt++)); do
        if curl --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$app_pid" 2>/dev/null || break
        sleep .1
    done
    cat "$proof/original.log" >&2
    return 1
}
# Sets CASE_RECORDING and CASE_BODY for the recorded case.
record_case() {
    local name=$1 case_proof=$2 path=$3 method=${4:-GET} inputs
    mkdir -p "$case_proof"
    inputs=$case_proof/inputs.jsonl
    jq -nc --arg name "$name" --arg method "$method" --arg path "$path" '{name:$name,method:$method,path:$path}' >"$inputs"
    CASE_RECORDING=$case_proof/recording
    mkdir "$CASE_RECORDING"
    "${clean[@]}" "$recorder" app record "$CASE_RECORDING" --name "$name" --http --no-traps \
        --port "$port" --inputs "$inputs" --ready 'GET /health' --ready-timeout 120 --json -- \
        npm --prefix "$lab" run dev >"$case_proof/record.json"
    jq -e '.cases == 1 and (.recorded | length == 1)' "$case_proof/record.json" >/dev/null
    CASE_BODY=$(jq -er '.dir' "$case_proof/record.json")/$name.body
}

# Insert synthetic subscription rows for the happy-path case; target_key is NOT NULL.
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
    -v session="$session" -v thread="$thread" -v resource="$resource" -v project="$project" <<'SQL'
BEGIN;
DELETE FROM integration_subscriptions WHERE id IN ('f0000000-0000-4000-8000-000000000001', 'f0000000-0000-4000-8000-000000000002');
INSERT INTO integration_subscriptions
  (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at)
VALUES
  ('f0000000-0000-4000-8000-000000000001', 'gitlab', 'local',
   'change-request:gitlab:gitlab.example:' || :'project' || ':42', :'session', NULL, :'thread',
   'subscribed', '{"host":"gitlab.example","projectPath":"acme/alpha","changeRequestId":"42"}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('f0000000-0000-4000-8000-000000000002', 'gitlab', 'local',
   'change-request:gitlab:gitlab.example:' || :'project' || ':99', :'resource', NULL, :'thread',
   'subscribed', '{"host":"gitlab.example","projectPath":"acme/beta","changeRequestId":"99"}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
COMMIT;
SQL

# The original creates its schema on startup. Stop it before the cases read the fixture rows.
start_original
stop_group "$app_pid"
app_pid=

# Happy path: session-scoped subscriptions.
happy_path="/web/gitlab/subscriptions?sessionId=$session&threadId=$thread"
record_case subscriptions-session "$proof/happy" "$happy_path"
happy_recording=$CASE_RECORDING happy_body=$CASE_BODY
jq -e '. == {subscriptions:[{id:"f0000000-0000-4000-8000-000000000001",repoFullName:"acme/alpha",pullRequestNumber:42,status:"subscribed",updatedAt:"2026-01-01T00:00:00.000Z",url:"https://gitlab.example/acme/alpha/-/merge_requests/42"}]}' \
    "$happy_body" >/dev/null || { echo 'Happy path response differed.' >&2; exit 1; }
"${clean[@]}" "$recorder" app replay "$happy_recording"
jq -e '. == {subscriptions:[{id:"f0000000-0000-4000-8000-000000000001",repoFullName:"acme/alpha",pullRequestNumber:42,status:"subscribed",updatedAt:"2026-01-01T00:00:00.000Z",url:"https://gitlab.example/acme/alpha/-/merge_requests/42"}]}' \
    "$happy_body" >/dev/null || { echo 'Replayed happy path response differed.' >&2; exit 1; }

# HEAD returns no body and no Content-Length, so the recorded body must be empty.
record_case subscriptions-head "$proof/head" "$happy_path" HEAD
head_recording=$CASE_RECORDING head_body=$CASE_BODY
[[ -f $head_body && ! -s $head_body ]] || { echo 'HEAD subscriptions response carried a body.' >&2; exit 1; }
"${clean[@]}" "$recorder" app replay "$head_recording"

# Store error: a request-time fault. Boot the original, rename its subscriptions table once it answers,
# request, then restore it. The original's status and body are the oracle for the native replay.
store_dir=$proof/store-error
mkdir "$store_dir"
printf '%s\n' "$happy_path" >"$store_dir/path"
start_original
sql -c "ALTER TABLE integration_subscriptions RENAME TO integration_subscriptions_parity_hidden;"
store_status=$(curl --noproxy '*' -sS -o "$store_dir/body" -w '%{http_code}' "$base$happy_path") || store_status=000
sql -c "ALTER TABLE integration_subscriptions_parity_hidden RENAME TO integration_subscriptions;"
stop_group "$app_pid"
app_pid=
printf '%s\n' "$store_status" >"$store_dir/status"
[[ $store_status == 500 ]] && jq -e '.error == "internal_error" and (.message | type == "string" and length > 0)' "$store_dir/body" >/dev/null || { echo "Store error response differed: $store_status" >&2; exit 1; }

# Malformed row: a JSON null in data makes the original's projection throw.
sql -c "UPDATE integration_subscriptions SET data = 'null'::jsonb WHERE id = 'f0000000-0000-4000-8000-000000000001';"
record_case subscriptions-malformed "$proof/malformed" "$happy_path"
malformed_recording=$CASE_RECORDING malformed_body=$CASE_BODY
jq -e '.error == "internal_error" and (.message | type == "string")' "$malformed_body" >/dev/null || { echo 'Malformed row response differed.' >&2; exit 1; }
"${clean[@]}" "$recorder" app replay "$malformed_recording"
jq -e '.error == "internal_error" and (.message | type == "string")' "$malformed_body" >/dev/null || { echo 'Replayed malformed row response differed.' >&2; exit 1; }

printf 'PASS: original GitLab subscriptions happy path, store error, and malformed row recordings verified. %s\n' "$proof"
