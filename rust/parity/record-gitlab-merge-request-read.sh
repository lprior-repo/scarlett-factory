#!/usr/bin/env bash
# Record the original GitLab merge-request read route using a synthetic loopback API only.
set -euo pipefail
if (($# != 3)); then
  echo "usage: $0 ISOLATED_LAB RECORDER GITLAB_MERGE_REQUEST_FIXTURE" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  echo 'Refusing: exact disposable parity DB opt-in and URL are required.' >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  if [[ ${interface//[[:space:]]/} != lo ]]; then
    echo 'Refusing: recorder must run in a namespace with loopback as its only interface.' >&2
    exit 2
  fi
done </proc/net/dev
for tool in ss curl jq realpath npm psql rustc; do
  command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 2; }
done
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
fixture_source=$(realpath -e -- "$3")
original_config="$lab/src/mastra/index.ts"
gitlab_api="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/api.js"
gitlab_integration="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/integration.js"
gitlab_version_control="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/version-control.js"
gitlab_routes="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/routes.js"
[[ -f $original_config ]] || { echo "Missing original Scarlett config: $original_config" >&2; exit 2; }
grep -Fq 'auth: new LocalFactoryAuth()' "$original_config" || { echo 'Refusing: original source no longer configures Scarlett LocalFactoryAuth.' >&2; exit 2; }
grep -Fq 'process.env.GITLAB_ACCESS_TOKEN?.trim()' "$original_config" || { echo 'Refusing: original source no longer reads GITLAB_ACCESS_TOKEN.' >&2; exit 2; }
grep -Fq 'process.env.GITLAB_BASE_URL' "$original_config" || { echo 'Refusing: original source no longer reads GITLAB_BASE_URL.' >&2; exit 2; }
[[ -f $gitlab_api && -f $gitlab_integration && -f $gitlab_version_control && -f $gitlab_routes ]] || { echo 'Missing pinned GitLab source.' >&2; exit 2; }
grep -Fq '"private-token": direct.accessToken' "$gitlab_api" || { echo 'Refusing: pinned SDK private-token wire contract changed.' >&2; exit 2; }
grep -Fq 'async getMergeRequest(projectId, mergeRequestIid)' "$gitlab_api" && grep -Fq 'merge_requests/${mergeRequestIid}' "$gitlab_api" || { echo 'Refusing: pinned merge-request GET path changed.' >&2; exit 2; }
grep -Fq 'connection.type === "oauth" && typeof connection.accessToken === "string"' "$gitlab_version_control" || { echo 'Refusing: pinned stored OAuth connection format changed.' >&2; exit 2; }
grep -Fq 'connection: {' "$gitlab_integration" && grep -Fq 'accessToken: DIRECT_CONNECTION_TOKEN' "$gitlab_integration" || { echo 'Refusing: pinned direct-connection sentinel changed.' >&2; exit 2; }
grep -Fq 'registerApiRoute("/web/gitlab/projects/:id/prs/:number"' "$gitlab_routes" || { echo 'Refusing: pinned merge-request route changed.' >&2; exit 2; }
for env_file in "$lab"/.env*; do
  [[ ${env_file##*/} == .env.example || ( ! -e $env_file && ! -L $env_file ) ]] || { echo 'Refusing: original lab contains a runtime env file.' >&2; exit 2; }
done
for port in 4128 43935; do
  if ss -Hln "sport = :$port" | grep -q .; then echo "Refusing: TCP port $port is already occupied." >&2; exit 2; fi
done
[[ -x $recorder ]] || { echo 'Recorder must be executable.' >&2; exit 2; }
recording=$(mktemp -d "$lab/gitlab-merge-request-read-oracle.XXXXXX")
mkdir -p "$recording/home" "$recording/tmp"
# The pre-existing Factory/project schema is required; all rows added here are synthetic.
psql "$expected_db" -Xq -v ON_ERROR_STOP=1 <<'SQL'
DO $$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000001' AND org_id = 'local') THEN
    RAISE EXCEPTION 'missing synthetic base project; initialize disposable DB with project-storage-fixtures.sql first';
  END IF;
END $$;
INSERT INTO source_control_installations (
  id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at
) VALUES (
  'b2000000-0000-4000-8000-000000000042', 'gitlab', 'local', 'local', 'synthetic-6001',
  'Synthetic GitLab', 'Group', '{"host":"127.0.0.1:43935","connection":{"type":"oauth","accessToken":"gitlab-direct-access-token"}}',
  '2026-12-05T00:00:00Z'
);
INSERT INTO source_control_repositories (
  id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at
) VALUES (
  'c2000000-0000-4000-8000-000000000042', 'b2000000-0000-4000-8000-000000000042',
  '6001', 'synthetic/merge-request-read', 'main', '{}', '2026-12-05T00:00:00Z', '2026-12-05T00:00:00Z'
);
INSERT INTO factory_project_source_control_connections (
  id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at
) VALUES (
  'd2000000-0000-4000-8000-000000000042', 'a1000000-0000-4000-8000-000000000001',
  'gitlab', 'b2000000-0000-4000-8000-000000000042', 'local', '2026-12-05T00:00:00Z'
);
INSERT INTO factory_project_repositories (
  id, connection_id, repository_id, branch, position, in_environment, last_build_status, created_at, updated_at
) VALUES (
  'e2000000-0000-4000-8000-000000000042', 'd2000000-0000-4000-8000-000000000042',
  'c2000000-0000-4000-8000-000000000042', 'main', 1, true, 'unbuilt', '2026-12-05T00:00:00Z', '2026-12-05T00:00:00Z'
);
SQL
fixture="$recording/gitlab-merge-request-read-fixture"
rustc --edition=2021 "$fixture_source" -o "$fixture"
fixture_log="$recording/gitlab-merge-request-read-fixture.jsonl"
: >"$fixture_log"
env -i PATH="$PATH" HOME="$recording/home" "$fixture" "$fixture_log" >"$recording/fixture.stdout" 2>"$recording/fixture.stderr" &
fixture_pid=$!
stop_processes() {
  if [[ -n ${original_pid:-} ]]; then kill -TERM "$original_pid" 2>/dev/null || true; wait "$original_pid" 2>/dev/null || true; original_pid=; fi
  if [[ -n ${fixture_pid:-} ]]; then kill -TERM "$fixture_pid" 2>/dev/null || true; wait "$fixture_pid" 2>/dev/null || true; fixture_pid=; fi
}
original_pid=
trap stop_processes EXIT
for ((attempt = 0; attempt < 100; attempt++)); do
  if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:43935/health >/dev/null 2>&1; then break; fi
  kill -0 "$fixture_pid" || { cat "$recording/fixture.stderr" >&2; exit 1; }
  sleep .1
done
curl --noproxy '*' -fsS --max-time 2 http://127.0.0.1:43935/health >/dev/null || { echo 'Merge request fixture did not become ready.' >&2; exit 1; }
token=synthetic-gitlab-token
clean=(env -i "PATH=$PATH" "HOME=$recording/home" "TMPDIR=$recording/tmp" LANG=C.UTF-8 TZ=UTC
  "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
  MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 MASTRA_AUTO_REFRESH_PROVIDERS=false FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  FACTORY_STATE_SECRET=gitlab-merge-request-read-oracle PORT=4128 HOST=127.0.0.1)
profiles=(success invalid-id wrong-org wrong-repository upstream-404 head-success)
for profile in "${profiles[@]}"; do
  name="gitlab-merge-request-$profile"
  input="$recording/$name-inputs.jsonl"
  project=a1000000-0000-4000-8000-000000000001
  link=e2000000-0000-4000-8000-000000000042
  iid=42
  base_profile=success
  method=GET
  case "$profile" in
    invalid-id) iid=not-a-number ;;
    wrong-org) project=a1000000-0000-4000-8000-000000000007 ;;
    wrong-repository) link=e2000000-0000-4000-8000-000000000099 ;;
    upstream-404) iid=404; base_profile=not-found ;;
    head-success) method=HEAD ;;
  esac
  jq -nc --arg name "$name" --arg method "$method" --arg path "/web/gitlab/projects/$link/prs/$iid?factoryProjectId=$project" '{name:$name,method:$method,path:$path}' >"$input"
  start_line=$(wc -l <"$fixture_log")
  mkdir -- "$recording/$name"
  "${clean[@]}" "GITLAB_ACCESS_TOKEN=$token" GITLAB_ACCESS_TOKEN_TYPE=personal "GITLAB_BASE_URL=http://127.0.0.1:43935/mrs/$base_profile" \
    "$recorder" app record "$recording/$name" --name "$name" --http --no-traps --port 4128 \
      --inputs "$input" --ready 'GET /health' --json -- npm --prefix "$lab" run dev >"$recording/$name.record.json" || {
        cat "$recording/$name.record.json" >&2; exit 1;
      }
  jq -e '.cases == 1 and (.recorded | length == 1)' "$recording/$name.record.json" >/dev/null || { cat "$recording/$name.record.json" >&2; echo "Recorder did not preserve one response for $name." >&2; exit 1; }
  dir=$(jq -er '.dir' "$recording/$name.record.json")
  status=$(awk '/^status = / {print $3}' "$dir/$name.toml")
  body="$dir/$name.body"
  case "$profile" in
    success)
      [[ $status == 200 ]] && jq -e '. == {number:42,title:"Synthetic merge request",url:"http://gitlab.invalid/acme-gl/alpha/-/merge_requests/42",author:"synthetic-author",assignees:["synthetic-assignee"],requestedReviewers:["synthetic-reviewer"],baseBranch:"main",headBranch:"feature/synthetic",createdAt:"2026-01-02T03:04:05.000Z",updatedAt:"2026-01-03T04:05:06.000Z",description:"Synthetic merge request description."}' "$body" >/dev/null || { echo 'Successful merge-request projection differed.' >&2; exit 1; }
      ;;
    head-success) [[ $status == 200 && ! -s $body ]] || { echo 'HEAD merge-request response carried a body.' >&2; exit 1; } ;;
    invalid-id) [[ $status == 400 ]] && jq -e '. == {error:"invalid_request"}' "$body" >/dev/null || { echo 'Invalid merge-request id response differed.' >&2; exit 1; } ;;
    wrong-org) [[ $status == 404 ]] && jq -e '. == {error:"factory_project_not_found"}' "$body" >/dev/null || { echo 'Wrong-org response differed.' >&2; exit 1; } ;;
    wrong-repository) [[ $status == 404 ]] && jq -e '. == {error:"project_repository_not_found"}' "$body" >/dev/null || { echo 'Wrong-repository response differed.' >&2; exit 1; } ;;
    upstream-404) [[ $status == 404 ]] && jq -e '. == {error:"merge_request_not_found"}' "$body" >/dev/null || { echo 'Upstream 404 response differed.' >&2; exit 1; } ;;
  esac
  if grep -Fq -- "$token" "$body"; then echo "Synthetic credential leaked in $name." >&2; exit 1; fi
  stop_original(){ if [[ -n ${original_pid:-} ]]; then kill -TERM "$original_pid" 2>/dev/null || true; wait "$original_pid" 2>/dev/null || true; original_pid=; fi; }
  stop_original
  count=$(($(wc -l <"$fixture_log") - start_line))
  expected_count=2
  if [[ $profile == success || $profile == upstream-404 || $profile == head-success ]]; then expected_count=4; fi
  [[ $count == "$expected_count" ]] || { echo "Unexpected upstream request count for $name: $count (expected $expected_count)." >&2; exit 1; }
  list_path="/mrs/$base_profile/api/v4/projects/6001/merge_requests?state=opened&order_by=updated_at&sort=desc&page=1&per_page=30"
  if [[ $expected_count == 4 ]]; then
    path="/mrs/$base_profile/api/v4/projects/6001/merge_requests/$iid"
    tail -n "+$((start_line + 1))" "$fixture_log" | jq -se --arg path "$path" --arg list_path "$list_path" '
      length == 4
      and all(.[]; .method == "GET" and .accept_json == true and .private_token_matches == true)
      and ([.[] | select(.path == $path)] | length == 2)
      and ([.[] | select(.path == $list_path)] | length == 2)
      and all(.[]; .path == $path or .path == $list_path)
    ' >/dev/null || { echo "Merge-request wire request differed for $name." >&2; exit 1; }
  elif [[ $expected_count == 2 ]]; then
    tail -n "+$((start_line + 1))" "$fixture_log" | jq -se --arg list_path "$list_path" '
      length == 2 and all(.[]; .method == "GET" and .path == $list_path and .accept_json == true and .private_token_matches == true)
    ' >/dev/null || { echo "Invalid-id wire request differed for $name." >&2; exit 1; }
  fi
  printf 'Recorded %s status=%s outbound_requests=%s\n' "$name" "$status" "$count"
done
# Store errors are request-time faults: boot the original, rename the link table once it answers,
# request, then restore it. The original's status and body are the oracle for the native replay.
store_dir=$recording/store-error-oracle
mkdir "$store_dir"
printf '%s\n' "/web/gitlab/projects/e2000000-0000-4000-8000-000000000042/prs/42?factoryProjectId=a1000000-0000-4000-8000-000000000001" >"$store_dir/path"
setsid "${clean[@]}" "GITLAB_ACCESS_TOKEN=$token" GITLAB_ACCESS_TOKEN_TYPE=personal \
  "GITLAB_BASE_URL=http://127.0.0.1:43935/mrs/success" npm --prefix "$lab" run dev >"$store_dir/original.log" 2>&1 &
original_pid=$!
for ((attempt = 0; attempt < 1200; attempt++)); do
  if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:4128/health >/dev/null 2>&1; then break; fi
  kill -0 "$original_pid" 2>/dev/null || { cat "$store_dir/original.log" >&2; exit 1; }
  sleep .1
done
psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -c "ALTER TABLE factory_project_source_control_connections RENAME TO factory_project_source_control_connections_parity_hidden;"
store_status=$(curl --noproxy '*' -sS -o "$store_dir/body" -w '%{http_code}' \
  "http://127.0.0.1:4128/web/gitlab/projects/e2000000-0000-4000-8000-000000000042/prs/42?factoryProjectId=a1000000-0000-4000-8000-000000000001") || store_status=000
psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -c "ALTER TABLE factory_project_source_control_connections_parity_hidden RENAME TO factory_project_source_control_connections;"
kill -TERM -- "-$original_pid" 2>/dev/null || true
wait "$original_pid" 2>/dev/null || true
original_pid=
printf '%s\n' "$store_status" >"$store_dir/status"
[[ $store_status == 500 ]] && jq -e '.error == "internal_error" and (.message | type == "string" and length > 0)' "$store_dir/body" >/dev/null || { echo "Store error response differed: $store_status" >&2; exit 1; }
stop_processes
trap - EXIT
printf 'PASS: seven original GitLab merge-request recordings; synthetic projection, validation/tenant/repository short-circuits, store error, upstream 404, HEAD without body, and exact loopback GET headers/path verified. %s\n' "$recording"
