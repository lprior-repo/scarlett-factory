#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
capture_http() {
  CAPTURE_HTTP_TIMEOUT=20 bash "$root/capture-controller-http.sh" "$root/capture-web-project-source-control.jsonl"
}

normalize() {
  jq -ncj --slurpfile http "$1" --slurpfile rows "$2" '
    def uuid: "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
    def fixture: test("^5c000000-0000-4000-8000-[0-9a-f]{12}$");
    {requests:$http[0], after:$rows[0]}
    | (reduce (.. | strings | scan(uuid; "i")) as $id ({};
         if ($id | fixture) or has($id) then . else .[$id] = "<uuid-\(length)>" end)) as $ids
    | walk(
        if type != "string" then .
        elif test("^\\d{4}-\\d{2}-\\d{2}T\\d{2}:\\d{2}:\\d{2}\\.\\d{3}Z$") and (startswith("2026-02-") | not) then "<time>"
        else gsub("(?<id>\(uuid))"; $ids[.id] // .id; "i")
        end)
  '
}

dump_rows() {
  local db=$1
  local connections links repositories sessions session_repositories intake
  connections=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object(
  'id',id,'factoryProjectId',factory_project_id,'integrationId',integration_id,
  'installationId',installation_id,'createdByUserId',created_by_user_id) ORDER BY factory_project_id, integration_id, installation_id),'[]'::json)
FROM factory_project_source_control_connections;
SQL
)
  links=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object(
  'id',id,'connectionId',connection_id,'repositoryId',repository_id,'branch',branch,
  'setupCommand',setup_command,'teardownCommand',teardown_command,'position',position,
  'inEnvironment',in_environment,'lastBuildStatus',last_build_status,'lastBuildError',last_build_error) ORDER BY connection_id, repository_id),'[]'::json)
FROM factory_project_repositories;
SQL
)
  repositories=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object(
  'id',id,'installationId',installation_id,'externalId',external_id,'slug',slug,
  'defaultBranch',default_branch,'providerMetadata',provider_metadata) ORDER BY id),'[]'::json)
FROM source_control_repositories;
SQL
)
  sessions=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'sessionId',session_id) ORDER BY session_id),'[]'::json)
FROM source_control_sessions;
SQL
)
  session_repositories=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'sessionId',session_id) ORDER BY session_id),'[]'::json)
FROM source_control_session_repositories;
SQL
)
  intake=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('orgId',org_id,'config',config) ORDER BY org_id),'[]'::json)
FROM intake_org_settings;
SQL
)
  jq -n --argjson connections "$connections" --argjson links "$links" --argjson repositories "$repositories" \
    --argjson sessions "$sessions" --argjson session_repositories "$session_repositories" --argjson intake "$intake" \
    '{connections:$connections,links:$links,repositories:$repositories,sessions:$sessions,
      sessionRepositories:$session_repositories,intake:$intake}'
}
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  load_schema() {
    for schema in mastra intake-integrations projects-runs; do
      psql -Xq -v ON_ERROR_STOP=1 -h 127.0.0.1 -p 54339 -U factory -d "$db" -f "$root/whole-schema-$schema.sql"
    done
  }
  start() {
    local kind=$1 log deadline
    log="$LAB/$kind.log"
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        GITHUB_ACCESS_TOKEN=synthetic-github-token GITLAB_ACCESS_TOKEN=synthetic-gitlab-token \
        GITLAB_BASE_URL=http://127.0.0.1:43999 \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
        SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    deadline=$((SECONDS + 90))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  start original
  stop
  psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/sql/web-project-source-control-fixtures.sql"
  start original
  capture_http >"$LAB/http.json"
  stop
  dump_rows "$db" >"$LAB/rows.json"
  normalize "$LAB/http.json" "$LAB/rows.json" >"$LAB/original.json"
  if [[ -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    load_schema
    start native
    stop
    psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/sql/web-project-source-control-fixtures.sql"
    start native
    capture_http >"$LAB/native.json"
    stop
    dump_rows "$db" >"$LAB/native-rows.json"
    normalize "$LAB/native.json" "$LAB/native-rows.json" >"$LAB/native-full.json"
    if ! diff -u <(jq -S . "$LAB/original.json") <(jq -S . "$LAB/native-full.json"); then
      cat "$LAB/native.log" >&2
      exit 1
    fi
    printf "Matched %s project source-control cases against the original.\n" \
      "$(jq 'length' "$LAB/native.json")"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-web-project-source-control.sh <Scarlett app checkout> [native binary]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/capture-web-project-source-control.sh" "$app" ${binary:+"$binary"}
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar -C "$app" -cf - \
  --exclude=node_modules --exclude=.beads --exclude=.cargo --exclude=target \
  --exclude=.git --exclude=.jj --exclude=.direnv --exclude=.worktrees \
  --exclude='*.log' --exclude='.env' --exclude='.env.*' \
  --exclude=__pycache__ --exclude=.pytest_cache --exclude=.DS_Store \
  . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" \
  /bin/bash "$root/capture-web-project-source-control.sh" --inner
cp "$lab/original.json" "$root/web-project-source-control-original.json"
