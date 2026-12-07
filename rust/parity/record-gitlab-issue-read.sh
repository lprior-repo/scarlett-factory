#!/usr/bin/env bash
# Record the original GitLab issue-read route against a local, read-only GitLab fixture.
set -euo pipefail
if (($# != 2)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
    printf 'Usage: %s ISOLATED_LAB RUST_ANYTHING (disposable parity DB only)\n' "${0##*/}"
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the GitLab issue replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { printf 'Refusing lab runtime env file.\n' >&2; exit 2; }
done
proof=$(mktemp -d "$lab/gitlab-issue-read-replay.XXXXXX")
printf 'GitLab issue read replay: %s\n' "$proof"
port=43972 gitlab_port=43973 base=http://127.0.0.1:43972
project=ea100000-0000-4000-8000-000000000001
unbound_project=ea100000-0000-4000-8000-000000000002
owner_missing=ea100000-0000-4000-8000-000000000099
binding_id=ea200000-0000-4000-8000-000000000001
settings_id=ea300000-0000-4000-8000-000000000001
export TZ=UTC PGOPTIONS='-c timezone=UTC' MASTRA_TELEMETRY_DISABLED=1
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=gitlab-issue-read-parity
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
export GITLAB_ACCESS_TOKEN=synthetic-gitlab-issue-read-token GITLAB_BASE_URL="http://127.0.0.1:$gitlab_port"
export GITLAB_ACCESS_TOKEN_TYPE=personal
gitlab_routes="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/routes.js"
gitlab_api="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/api.js"
[[ -f $gitlab_routes && -f $gitlab_api ]] || { printf 'Missing pinned GitLab integration source.\n' >&2; exit 2; }
grep -Fq 'registerApiRoute("/web/gitlab/issues/:issueId"' "$gitlab_routes" ||
    { printf 'Pinned GitLab issue-read route is not present.\n' >&2; exit 2; }
grep -Fq '"private-token": direct.accessToken' "$gitlab_api" ||
    { printf 'Pinned GitLab SDK private-token wire contract changed.\n' >&2; exit 2; }
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
setsid_bin=$(command -v setsid)
wire_log=$proof/gitlab-wire.log
mock=$proof/gitlab-fixture
rustc --edition=2021 "$source_dir/gitlab-issue-read-fixture.rs" -o "$mock"
"$setsid_bin" "$mock" "$gitlab_port" "$wire_log" >"$proof/gitlab-fixture.log" 2>&1 &
mock_pid=$!
app_pid=
stop_group() {
    local pid=$1
    [[ -n $pid ]] || return 0
    kill -TERM -- "-$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
}
cleanup() {
    stop_group "$app_pid"
    stop_group "$mock_pid"
}
trap cleanup EXIT
for ((attempt=0; attempt<100; attempt++)); do
    if curl -fsS --max-time 1 "http://127.0.0.1:$gitlab_port/health" >/dev/null 2>&1; then break; fi
    kill -0 "$mock_pid" 2>/dev/null || { cat "$proof/gitlab-fixture.log" >&2; exit 1; }
    sleep .1
done

mkdir -p -- "$proof/home" "$proof/tmp"
clean=(env -i "PATH=$PATH" "HOME=$proof/home" "TMPDIR=$proof/tmp" LANG=C.UTF-8 TZ=UTC
    "DATABASE_URL=$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
    PGOPTIONS='-c timezone=UTC' MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 MASTRA_AUTO_REFRESH_PROVIDERS=false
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

# The original creates its schema on startup. Stop it before adding fixture-only rows.
start_original
stop_group "$app_pid"
app_pid=
source_id=$(printf '{"version":2,"host":"127.0.0.1:%s","projectId":"740"}' "$gitlab_port" | base64 -w0 | tr '+/' '-_' | tr -d '=')
source_id="gitlab-project:$source_id"
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -v project="$project" -v unbound="$unbound_project" \
    -v binding="$binding_id" -v settings="$settings_id" -v source_id="$source_id" <<'SQL'
BEGIN;
DELETE FROM intake_source_subscriptions WHERE id = :'binding';
DELETE FROM factory_projects WHERE id IN (:'project', :'unbound');
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES (:'project', 'local', 'local', 'Synthetic GitLab read fixture', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
       (:'unbound', 'local', 'local', 'Synthetic GitLab unbound fixture', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at)
VALUES (:'settings', 'local', jsonb_build_object('gitlab', jsonb_build_object('enabled', true, 'sourceIds', jsonb_build_array(:'source_id'))),
        '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (org_id) DO UPDATE SET config = jsonb_set(COALESCE(intake_org_settings.config, '{}'::jsonb),
  '{gitlab}', EXCLUDED.config->'gitlab', true), updated_at = EXCLUDED.updated_at;
INSERT INTO intake_source_subscriptions
  (id, org_id, integration_id, source_id, factory_project_id, labels, created_at, updated_at)
VALUES (:'binding', 'local', 'gitlab', :'source_id', :'project', '[]', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
COMMIT;
SQL

issue17=$(printf '{"version":2,"host":"127.0.0.1:%s","projectId":"740","issueIid":17,"custom":true}' "$gitlab_port" | base64 -w0 | tr '+/' '-_' | tr -d '=')
issue18=$(printf '{"version":2,"host":"127.0.0.1:%s","projectId":"740","issueIid":18}' "$gitlab_port" | base64 -w0 | tr '+/' '-_' | tr -d '=')
unselected=$(printf '{"version":2,"host":"127.0.0.1:%s","projectId":"741","issueIid":17}' "$gitlab_port" | base64 -w0 | tr '+/' '-_' | tr -d '=')
store_error_issue=$(printf '{"version":2,"host":"127.0.0.1:%s","projectId":"740","issueIid":17,"store_error":true}' "$gitlab_port" | base64 -w0 | tr '+/' '-_' | tr -d '=')
inputs=$proof/inputs.jsonl
jq -cn --arg owner "$owner_missing" --arg project "$project" --arg unbound "$unbound_project" \
    --arg issue17 "gitlab-issue%3A$issue17" --arg issue18 "gitlab-issue%3A$issue18" \
    --arg unselected "gitlab-issue%3A$unselected" --arg store_error "gitlab-issue%3A$store_error_issue" '
    [
      {name:"issue-owner-not-found-before-source-check",method:"GET",path:("/web/gitlab/issues/"+$issue17+"?factoryProjectId="+$owner)},
      {name:"issue-source-selected-but-unbound",method:"GET",path:("/web/gitlab/issues/"+$issue17+"?factoryProjectId="+$unbound)},
      {name:"issue-source-not-selected",method:"GET",path:("/web/gitlab/issues/"+$unselected+"?factoryProjectId="+$project)},
      {name:"issue-positive-canonical-opaque-extension",method:"GET",path:("/web/gitlab/issues/"+$issue17+"?factoryProjectId="+$project)},
      {name:"issue-upstream-404",method:"GET",path:("/web/gitlab/issues/"+$issue18+"?factoryProjectId="+$project)}
    ][]' > "$inputs"
: > "$wire_log"
recording=$proof/recording
mkdir "$recording"
"${clean[@]}" "$recorder" app record "$recording" --name gitlab-issue-read --http --no-traps \
    --port "$port" --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 --json -- \
    npm --prefix "$lab" run dev >"$proof/record.json"
cat "$proof/record.json"
count=$(wc -l < "$inputs")
jq -e --argjson count "$count" '.cases == $count and (.recorded | length == $count)' "$proof/record.json" >/dev/null

# Drive a store error by breaking the intake binding schema, then verify the original's
# 502 gitlab_fetch_failed short-circuit is preserved.
store_proof=$proof/store-error
mkdir "$store_proof"
sql -c "BEGIN;"
sql -c "DROP TABLE IF EXISTS intake_source_subscriptions;"
sql -c "CREATE TABLE intake_source_subscriptions (dummy TEXT);"
sql -c "COMMIT;"
store_inputs=$store_proof/inputs.jsonl
jq -nc --arg store_error "gitlab-issue%3A$store_error_issue" --arg project "$project" \
    '{name:"issue-store-error",method:"GET",path:("/web/gitlab/issues/"+$store_error+"?factoryProjectId="+$project)}' > "$store_inputs"
: > "$wire_log"
store_recording=$store_proof/recording
mkdir "$store_recording"
"${clean[@]}" "$recorder" app record "$store_recording" --name gitlab-issue-store-error --http --no-traps \
    --port "$port" --inputs "$store_inputs" --ready 'GET /health' --ready-timeout 30 --json -- \
    npm --prefix "$lab" run dev >"$store_proof/record.json"
jq -e '.cases == 1 and (.recorded | length == 1)' "$store_proof/record.json" >/dev/null
store_case_dir=$(jq -er '.dir' "$store_proof/record.json")
store_body="$store_case_dir/issue-store-error.body"
jq -e '. == {error:"gitlab_fetch_failed"}' "$store_body" >/dev/null || { echo 'Store error response differed.' >&2; exit 1; }
"$recorder" app replay "$store_recording"
jq -e '. == {error:"gitlab_fetch_failed"}' "$store_body" >/dev/null || { echo 'Replayed store error response differed.' >&2; exit 1; }
sql -c "BEGIN;"
sql -c "DROP TABLE intake_source_subscriptions;"
sql -c "CREATE TABLE intake_source_subscriptions (id TEXT PRIMARY KEY, org_id TEXT NOT NULL, integration_id TEXT NOT NULL, source_id TEXT NOT NULL, factory_project_id TEXT NOT NULL, labels JSONB, created_at TIMESTAMPTZ, updated_at TIMESTAMPTZ);"
sql -c "INSERT INTO intake_source_subscriptions (id, org_id, integration_id, source_id, factory_project_id, labels, created_at, updated_at) VALUES ('$binding_id', 'local', 'gitlab', '$source_id', '$project', '[]', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');"
sql -c "COMMIT;"

cases=$recording/rust/app-cases/http
jq -e '.error == "factory_project_not_found"' "$cases/issue-owner-not-found-before-source-check.body" >/dev/null
jq -e '.error == "gitlab_issue_not_routed"' "$cases/issue-source-selected-but-unbound.body" >/dev/null
jq -e '.error == "gitlab_issue_not_routed"' "$cases/issue-source-not-selected.body" >/dev/null
jq -e '.id == "17" and .identifier == "omp/fixture#17" and .title == "Synthetic fixture issue" and
    .comments == [{author:"Fixture Commenter",body:"Synthetic note",createdAt:"2026-01-04T05:06:07.000Z"}]' \
    "$cases/issue-positive-canonical-opaque-extension.body" >/dev/null
jq -e '.error == "gitlab_issue_not_found"' "$cases/issue-upstream-404.body" >/dev/null
expected=$'GET /api/v4/projects/740\nGET /api/v4/projects/740/issues?state=opened&scope=all&order_by=updated_at&sort=desc&page=1&per_page=30&with_labels_details=true\nGET /api/v4/projects/740\nGET /api/v4/projects/740/issues?iids%5B%5D=17&state=all&scope=all&with_labels_details=true\nGET /api/v4/projects/740/issues/17/notes?order_by=created_at&sort=asc&page=1&per_page=100\nGET /api/v4/projects/740\nGET /api/v4/projects/740/issues?iids%5B%5D=18&state=all&scope=all&with_labels_details=true'
expected_record="$expected"$'\n'"$expected"
[[ $(LC_ALL=C sort "$wire_log") == "$(printf '%s\n' "$expected_record" | LC_ALL=C sort)" ]] || { printf 'Unexpected original GitLab wire calls:\n' >&2; cat "$wire_log" >&2; exit 1; }
: > "$wire_log"
"$recorder" app replay "$recording"
[[ $(LC_ALL=C sort "$wire_log") == "$(printf '%s\n' "$expected" | LC_ALL=C sort)" ]] || { printf 'Unexpected replay GitLab wire calls:\n' >&2; cat "$wire_log" >&2; exit 1; }
printf 'PASS original-only source ownership, selection, binding, canonical opaque issue fetch, notes, and upstream 404 recordings verified. %s\n' "$recording"
