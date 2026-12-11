#!/usr/bin/env bash
# Compare original/native GitLab project identity reconciliation against synthetic loopback GitLab.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi

if (($# != 3)); then
  printf 'usage: %s ORIGINAL_LAB NATIVE_BINARY GITLAB_PROJECTS_FIXTURE\n' "${0##*/}" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Run against the exact opted-in disposable Scarlett parity database.\n' >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  if [[ ${interface//[[:space:]]/} != lo ]]; then
    printf 'Run this replay in a network namespace with only loopback.\n' >&2
    exit 2
  fi
done </proc/net/dev

for tool in curl jq npm psql realpath ss base64 tr; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
lab=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
fixture=$(realpath -e -- "$3")
original_config=$lab/src/mastra/index.ts
pinned_api=$lab/node_modules/@mastra/factory/dist/integrations/gitlab/api.js
pinned_routes=$lab/node_modules/@mastra/factory/dist/integrations/gitlab/routes.js
pinned_integration=$lab/node_modules/@mastra/factory/dist/integrations/gitlab/integration.js
[[ -f $original_config && -f $pinned_api && -f $pinned_routes && -f $pinned_integration ]] || {
  printf 'Missing original Scarlett or pinned installed Factory GitLab sources.\n' >&2; exit 2;
}
for guard in 'auth: new LocalFactoryAuth()' 'process.env.GITLAB_ACCESS_TOKEN?.trim()' \
  "process.env.GITLAB_ACCESS_TOKEN_TYPE === 'group' ? 'group' : 'personal'" 'process.env.GITLAB_BASE_URL'; do
  grep -Fq -- "$guard" "$original_config" || {
    printf 'Refusing: original Scarlett LocalFactoryAuth/GitLab config guard changed: %s\n' "$guard" >&2; exit 2;
  }
done
grep -Fq '"private-token": direct.accessToken' "$pinned_api" || {
  printf 'Refusing: pinned GitLab private-token header contract changed.\n' >&2; exit 2;
}
grep -Fq 'per_page: 100' "$pinned_api" && grep -Fq 'if (projects.length < 100) break;' "$pinned_integration" && \
  grep -Fq 'registerApiRoute("/web/gitlab/projects"' "$pinned_routes" || {
    printf 'Refusing: pinned GitLab projects pagination/route contract changed.\n' >&2; exit 2;
  }
[[ -x $candidate && -x $fixture ]] || { printf 'Native binary and fixture must be executable.\n' >&2; exit 2; }
for env_file in "$lab"/.env*; do
  [[ ${env_file##*/} == .env.example || ( ! -e $env_file && ! -L $env_file ) ]] || {
    printf 'Refusing lab containing dotenv config: %s\n' "$env_file" >&2; exit 2;
  }
done
for port in 4128 43935; do
  if ss -ltnH "sport = :$port" | grep -q .; then
    printf 'Required loopback port %s is already occupied.\n' "$port" >&2; exit 2
  fi
done

work=$(mktemp -d "${TMPDIR:-/tmp}/gitlab-project-identities.XXXXXX")
printf 'GitLab project identity replay: %s\n' "$work"
mkdir -p "$work/home" "$work/tmp" "$work/no-node"
# Encode the real pinned opaque IDs from synthetic payloads; never bake in an answer.
opaque() {
  jq -cjn "$1" | base64 | tr -d '\n=' | tr '/+' '_-'
}
legacy=$(opaque '{projectId:"17",connectionId:"synthetic-connection-a",projectPath:"synthetic/group/project"}')
legacy_b=$(opaque '{projectId:"17",connectionId:"synthetic-connection-b",projectPath:"synthetic/group/project"}')
canonical=$(opaque '{version:2,host:"127.0.0.1:43935",projectId:"17"}')
legacy="gitlab-project:$legacy"
legacy_b="gitlab-project:$legacy_b"
canonical="gitlab-project:$canonical"

# Keep Node and npm out of every native process PATH, including the direct server run.
for tool in curl; do ln -s "$(command -v "$tool")" "$work/no-node/$tool"; done
if PATH="$work/no-node" command -v node >/dev/null 2>&1 || PATH="$work/no-node" command -v npm >/dev/null 2>&1; then
  printf 'Native PATH unexpectedly exposes Node or npm.\n' >&2; exit 2
fi
native_wrapper=$work/native-without-node
printf '#!/bin/bash\nexport PATH=%q SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' \
  "$work/no-node" "$candidate" >"$native_wrapper"
chmod +x "$native_wrapper"

psql_run=(psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1)
# Start and stop original once before fixture insertion to let the real app establish its schema.
seed_log=$work/original-schema.log
setsid env -i "PATH=$PATH" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC \
  PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory DATABASE_URL="$DATABASE_URL" \
  SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
  FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  FACTORY_STATE_SECRET=gitlab-project-identity-replay PORT=4128 HOST=127.0.0.1 \
  npm --prefix "$lab" run dev >"$seed_log" 2>&1 &
server_pid=$!
stop_server() {
  if [[ -n ${server_pid:-} ]]; then
    kill -TERM -- "-$server_pid" 2>/dev/null || kill -TERM "$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
    server_pid=
  fi
}
stop_fixture() {
  if [[ -n ${fixture_pid:-} ]]; then kill "$fixture_pid" 2>/dev/null || true; wait "$fixture_pid" 2>/dev/null || true; fixture_pid=; fi
}
cleanup() { stop_server; stop_fixture; }
trap cleanup EXIT
ready=false
for ((attempt=0; attempt<150; attempt++)); do
  if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:4128/health >/dev/null 2>&1; then ready=true; break; fi
  kill -0 "$server_pid" 2>/dev/null || break
  sleep .1
done
if [[ $ready != true ]]; then cat "$seed_log" >&2; printf 'Original server failed to create schema/become ready.\n' >&2; exit 1; fi
stop_server
for table in intake_source_subscriptions intake_org_settings audit_events; do
  "${psql_run[@]}" -Atqc "SELECT to_regclass('$table') IS NOT NULL" | grep -qx t || {
    printf 'Original server did not create required table %s.\n' "$table" >&2; exit 1;
  }
done

fixture_log=$work/gitlab-projects.jsonl
: >"$fixture_log"
env -i "PATH=$work/no-node" "HOME=$work/home" "$fixture" "$fixture_log" >"$work/fixture.stdout" 2>"$work/fixture.stderr" &
fixture_pid=$!
ready=false
for ((attempt=0; attempt<100; attempt++)); do
  if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:43935/health >/dev/null 2>&1; then ready=true; break; fi
  kill -0 "$fixture_pid" 2>/dev/null || break
  sleep .1
done
if [[ $ready != true ]]; then cat "$work/fixture.stderr" >&2; printf 'GitLab projects fixture failed to become ready.\n' >&2; exit 1; fi

# Remove only the fixed synthetic fixture rows, preserve all other orgs and settings,
# and seed one local-org case plus an unrelated-org sentinel for every mode/case.
seed_case() {
  local case_name=$1
  local sources config_json
  case $case_name in
    rename) sources="[\"$legacy\"]" ;;
    duplicate) sources="[\"$legacy_b\",\"$legacy\"]" ;;
    conflict) sources="[\"$legacy\"]" ;;
    *) printf 'unknown case %s\n' "$case_name" >&2; return 2 ;;
  esac
  config_json=$(jq -cn --argjson ids "$sources" '{gitlab:{enabled:true,sourceIds:$ids}}')
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -v case="$case_name" -v legacy="$legacy" \
    -v legacy_b="$legacy_b" -v canonical="$canonical" -v config="$config_json" <<'SQL'
BEGIN;
DELETE FROM intake_source_subscriptions WHERE id IN
 ('78000000-0000-4000-8000-000000000001','78000000-0000-4000-8000-000000000002','78000000-0000-4000-8000-000000000003');
DELETE FROM intake_source_subscriptions WHERE id='78000000-0000-4000-8000-000000000004';
INSERT INTO intake_org_settings(id,org_id,config,created_at,updated_at)
 VALUES ('78000000-0000-4000-8000-000000000010','local', :'config'::json, '2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')
 ON CONFLICT (org_id) DO UPDATE SET config=jsonb_set(COALESCE(intake_org_settings.config::jsonb,'{}'::jsonb),'{gitlab}',EXCLUDED.config::jsonb->'gitlab',true)::json,
 updated_at='2026-01-01T00:00:00Z';
INSERT INTO intake_source_subscriptions(id,org_id,integration_id,source_id,factory_project_id,labels,created_by_user_id,created_at,updated_at)
 VALUES
 ('78000000-0000-4000-8000-000000000001','local','gitlab',:'legacy','78000000-0000-4000-8000-000000000020','["Backend"]','local','2026-01-01T00:00:01Z','2026-01-01T00:00:01Z'),
 ('78000000-0000-4000-8000-000000000002','local','gitlab',:'legacy_b','78000000-0000-4000-8000-000000000020','["Backend"]','local','2026-01-01T00:00:02Z','2026-01-01T00:00:02Z'),
 ('78000000-0000-4000-8000-000000000003','local','gitlab',:'canonical','78000000-0000-4000-8000-000000000020','["Different"]','local','2026-01-01T00:00:03Z','2026-01-01T00:00:03Z'),
 ('78000000-0000-4000-8000-000000000004','identity-unrelated','gitlab',:'legacy','78000000-0000-4000-8000-000000000021',NULL,'local','2026-01-01T00:00:04Z','2026-01-01T00:00:04Z');
-- Keep legacy source IDs distinct so the duplicate scenario collapses two real identities.
DELETE FROM intake_source_subscriptions WHERE id='78000000-0000-4000-8000-000000000002' AND :'case' <> 'duplicate';
DELETE FROM intake_source_subscriptions WHERE id='78000000-0000-4000-8000-000000000003' AND :'case' <> 'conflict';
COMMIT;
SQL
}

snapshot() {
  local case_name=$1
  psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -v canonical="$canonical" -v case="$case_name" <<'SQL'
SELECT jsonb_build_object(
 'subscriptions',(SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.id),'[]'::jsonb) FROM intake_source_subscriptions s
   WHERE s.id IN ('78000000-0000-4000-8000-000000000001','78000000-0000-4000-8000-000000000002','78000000-0000-4000-8000-000000000003','78000000-0000-4000-8000-000000000004')),
 'config',(SELECT to_jsonb(c) FROM intake_org_settings c WHERE c.org_id='local'),
 'matching_audit',(SELECT COALESCE(jsonb_agg(jsonb_build_object('org_id',a.org_id,'actor_id',a.actor_id,'actor_type',a.actor_type,'action',a.action,'targets',a.targets,'metadata',a.metadata,'factory_project_id',a.factory_project_id,'project_repository_id',a.project_repository_id) ORDER BY a.occurred_at,a.id),'[]'::jsonb)
   FROM audit_events a WHERE a.org_id='local' AND a.action='factory.intake.config_updated'
   AND a.targets::jsonb @> jsonb_build_array(jsonb_build_object('type','intake_source','id',:'canonical'))),
 'org_audit',(SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id),'[]'::jsonb)
   FROM audit_events a WHERE a.org_id='local')
)::text;
SQL
}

start_mode() {
  local mode=$1 log=$2
  if [[ $mode == original ]]; then
    setsid env -i "PATH=$PATH" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC \
      PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory DATABASE_URL="$DATABASE_URL" \
      SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=gitlab-project-identity-replay GITLAB_ACCESS_TOKEN=synthetic-gitlab-token \
      GITLAB_ACCESS_TOKEN_TYPE=personal GITLAB_BASE_URL=http://127.0.0.1:43935/projects/paginated \
      PORT=4128 HOST=127.0.0.1 npm --prefix "$lab" run dev >"$log" 2>&1 &
  else
    setsid env -i "PATH=$work/no-node" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC \
      PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory DATABASE_URL="$DATABASE_URL" \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
      SCARLETT_PARITY_LOCAL_GITLAB_STATUS=yes MASTRA_TELEMETRY_DISABLED=1 \
      RUST_ANYTHING_FALLBACK_LOG="$log.fallback" \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=gitlab-project-identity-replay GITLAB_ACCESS_TOKEN=synthetic-gitlab-token \
      GITLAB_ACCESS_TOKEN_TYPE=personal GITLAB_BASE_URL=http://127.0.0.1:43935/projects/paginated \
      PORT=4128 HOST=127.0.0.1 "$native_wrapper" >"$log" 2>&1 &
  fi
  server_pid=$!
  local ready=false
  for ((attempt=0; attempt<150; attempt++)); do
    if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:4128/health >/dev/null 2>&1; then ready=true; break; fi
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .1
  done
  if [[ $ready != true ]]; then cat "$log" >&2; printf '%s server failed to become ready.\n' "$mode" >&2; return 1; fi
}

for case_name in rename duplicate conflict; do
  for mode in original native; do
    seed_case "$case_name"
    before=$(snapshot "$case_name")
    before_audit_count=$(jq '.matching_audit | length' <<<"$before")
    start_mode "$mode" "$work/$case_name-$mode.log"
    status=$(curl --noproxy '*' -sS --max-time 20 -o "$work/$case_name-$mode.body" -w '%{http_code}' http://127.0.0.1:4128/web/gitlab/projects)
    stop_server
    if [[ $mode == native && -s "$work/$case_name-native.log.fallback" ]]; then
      printf 'Native %s replay used a logged Node fallback.\n' "$case_name" >&2; exit 1;
    fi
    after=$(snapshot "$case_name")
    after_audit_count=$(jq '.matching_audit | length' <<<"$after")
    jq -e -n --argjson before "$before" --argjson after "$after" '
      ([$before.subscriptions[] | select(.org_id=="identity-unrelated")] ==
       [$after.subscriptions[] | select(.org_id=="identity-unrelated")])
    ' >/dev/null || { printf '%s %s changed the unrelated org sentinel.\n' "$mode" "$case_name" >&2; exit 1; }
    printf '%s\n' "$status" >"$work/$case_name-$mode.status"
    jq -S . "$work/$case_name-$mode.body" >"$work/$case_name-$mode.body.json"
    jq -S . <<<"$after" >"$work/$case_name-$mode.state.json"
    if [[ $case_name == conflict ]]; then
      [[ $status == 409 ]] || { printf '%s conflict returned HTTP %s, expected 409.\n' "$mode" "$status" >&2; exit 1; }
      jq -e '.error == "gitlab_source_identity_conflict"' "$work/$case_name-$mode.body" >/dev/null || {
        printf '%s conflict response body was not the pinned identity conflict.\n' "$mode" >&2; exit 1;
      }
      [[ $before == "$after" ]] || { printf '%s conflict mutated DB state.\n' "$mode" >&2; diff -u <(jq -S . <<<"$before") <(jq -S . <<<"$after") >&2; exit 1; }
    else
      [[ $status == 200 ]] || { printf '%s %s returned HTTP %s, expected 200.\n' "$mode" "$case_name" "$status" >&2; exit 1; }
      jq -e --arg canonical "$canonical" 'any(.projects[]?; .id == $canonical)' "$work/$case_name-$mode.body" >/dev/null || {
        printf '%s %s response omitted canonical project source identity.\n' "$mode" "$case_name" >&2; exit 1;
      }
      jq -e --arg canonical "$canonical" --arg case "$case_name" '
        (.subscriptions | any(.[]; .source_id==$canonical and .factory_project_id=="78000000-0000-4000-8000-000000000020")) and
        (.config.config.gitlab.sourceIds == [$canonical]) and
        (.matching_audit | length >= 1 and (.[-1].org_id=="local") and .[-1].action=="factory.intake.config_updated" and
         .[-1].factory_project_id==null and .[-1].project_repository_id==null and
         (. as $audits | (if $case=="duplicate" then 2 else 1 end) as $migrated |
          $audits[-1].targets == [(range($migrated) | {"type":"intake_source","id":$canonical})] and
          $audits[-1].metadata == {"provider":"gitlab","migrated":$migrated,"__actorProfile":{"name":"Local user"}}))
      ' "$work/$case_name-$mode.state.json" >/dev/null || {
        printf '%s %s stored bindings, config, or audit receipt differed from the expected local migration.\n' "$mode" "$case_name" >&2; exit 1;
      }
      [[ $after_audit_count == $((before_audit_count + 1)) ]] || {
        printf '%s %s emitted an unexpected count of stored org audit events.\n' "$mode" "$case_name" >&2; exit 1;
      }
      if [[ $case_name == duplicate ]]; then
        jq -e --arg canonical "$canonical" '
          (.subscriptions | any(.[]; .id=="78000000-0000-4000-8000-000000000002" and .source_id==$canonical)) and
          (.subscriptions | all(.[]; .id!="78000000-0000-4000-8000-000000000001"))
        ' "$work/$case_name-$mode.state.json" >/dev/null
      fi
    fi
    jq -S 'del(.org_audit) | .subscriptions |= map(del(.updated_at)) | .config |= del(.updated_at) | .matching_audit=(.matching_audit[-1:] // [])' \
      "$work/$case_name-$mode.state.json" >"$work/$case_name-$mode.normalized.json"
    if [[ $mode == original ]]; then
      cp "$work/$case_name-original.status" "$work/$case_name.expected.status"
      cp "$work/$case_name-original.body" "$work/$case_name.expected.body"
      cp "$work/$case_name-original.normalized.json" "$work/$case_name.expected.normalized.json"
    else
      cmp "$work/$case_name.expected.status" "$work/$case_name-native.status"
      cmp "$work/$case_name.expected.body" "$work/$case_name-native.body"
      cmp "$work/$case_name.expected.normalized.json" "$work/$case_name-native.normalized.json"
    fi
    printf '%s %s: HTTP %s; response and stored effects captured.\n' "$case_name" "$mode" "$status"
  done
done

# All six HTTP requests must traverse both pages with the synthetic private token.
jq -se 'length == 12 and all(.[]; .method=="GET" and .private_token_matches==true) and
  ([.[].path | capture("page=(?<page>[0-9]+)") | .page] == ["1","2","1","2","1","2","1","2","1","2","1","2"])' \
  "$fixture_log" >/dev/null
stop_fixture
trap - EXIT
printf 'PASS: GitLab project identity rename, duplicate collapse, conflict no-write, exact org audit and original/native parity; Node absent for native. %s\n' "$work"

