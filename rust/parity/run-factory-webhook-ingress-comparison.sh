#!/usr/bin/env bash
set -euo pipefail
SECRET=oracle-github-secret
GITLAB_SECRET=oracle-gitlab-secret
AUTHORIZED_BOTS='Ops-Bot[bot], ,ops-extra[bot]'
SCRIPT=$(realpath -e -- "$0")
CASES=$(dirname "$SCRIPT")/webhook-ingress-cases.txt
GITLAB_CASES=$(dirname "$SCRIPT")/webhook-ingress-gitlab-cases.txt
DB=scarlett_rust_parity

gitlab_body() {
  local kind=$1 sender=$2 note=$3 action=$4
  local project='{"id":99,"path":"repo","path_with_namespace":"octo/repo","web_url":"https://gitlab.example/octo/repo"}'
  case $kind in
    push) jq -nc --arg sender "$sender" --argjson project "$project" '{object_kind:"push",ref:"refs/heads/main",user_username:$sender,project:$project}' ;;
    note) jq -nc --arg sender "$sender" --arg note "$note" --argjson project "$project" '{object_kind:"note",user_username:$sender,project:$project,object_attributes:{id:5,noteable_type:"MergeRequest",note:$note,url:"https://gitlab.example/octo/repo/-/merge_requests/7#note_5"},merge_request:{id:7,iid:7,title:"oracle mr"}}' ;;
    note-issue) jq -nc --arg sender "$sender" --arg note "$note" --argjson project "$project" '{object_kind:"note",user_username:$sender,project:$project,object_attributes:{id:6,noteable_type:"Issue",note:$note,url:"https://gitlab.example/octo/repo/-/issues/7#note_6"},issue:{id:3,iid:7,title:"oracle issue"}}' ;;
    note-commit) jq -nc --arg sender "$sender" --arg note "$note" --argjson project "$project" '{object_kind:"note",user_username:$sender,project:$project,object_attributes:{id:7,noteable_type:"Commit",note:$note,url:"https://gitlab.example/octo/repo/-/commit/abc#note_7"},commit:{id:"abc",message:"oracle"}}' ;;
    merge_request) jq -nc --arg sender "$sender" --argjson project "$project" '{object_kind:"merge_request",user:{username:$sender},project:$project,object_attributes:{iid:7,action:"open",state:"opened",url:"https://gitlab.example/octo/repo/-/merge_requests/7",source_branch:"feat",target_branch:"main"}}' ;;
    issue-open|issue-updated|issue-close) jq -nc --arg sender "$sender" --arg action "$action" --argjson project "$project" '{object_kind:"issue",user:{username:$sender},project:$project,object_attributes:({id:3,iid:7,action:$action,state:(if $action=="close" then "closed" else "opened" end),title:"oracle issue",description:"fixture issue",url:"https://gitlab.example/octo/repo/-/issues/7",created_at:"2026-01-01T00:00:00Z",updated_at:"2026-01-02T00:00:00Z"} + (if $action=="update" then {changes:{title:{previous:"old",current:"oracle issue"}}} else {} end))}' ;;
    mr-merge|mr-close|mr-reopen) jq -nc --arg sender "$sender" --arg action "$action" --argjson project "$project" '{object_kind:"merge_request",user:{username:$sender},project:$project,object_attributes:{id:8,iid:7,action:$action,state:(if $action=="merge" then "merged" elif $action=="close" then "closed" else "opened" end),title:"oracle mr",url:"https://gitlab.example/octo/repo/-/merge_requests/7",source_branch:"feat",target_branch:"main",created_at:"2026-01-01T00:00:00Z",updated_at:"2026-01-02T00:00:00Z"}}' ;;
    malformed) printf '%s' '{not json' ;;
    array) printf '%s' '[]' ;;
  esac
}

run_inner() {
  local server='' fixture='' gitlab_fixture=''
  local db_url="postgres://factory@localhost/$DB?host=$LAB/pgsock"
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z ${gitlab_fixture:-} ]] || kill -TERM "$gitlab_fixture" 2>/dev/null || true
    [[ -z ${fixture:-} ]] || kill -TERM "$fixture" 2>/dev/null || true
  }
  trap cleanup EXIT
  psql_q() { psql -v ON_ERROR_STOP=1 -h "$LAB/pgsock" -U factory -d "$DB" -At -c "$1"; }
  snapshot() {
    psql -v ON_ERROR_STOP=1 -XqAt -h "$LAB/pgsock" -U factory -d "$DB" <<'SQL' | sed -E 's/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/UUID/g; s/"([a-zA-Z_]*(_at|At))":"[^"]*"/"\1":"TS"/g; s/"(enteredAt|exitedAt)": "[^"]*"/"\1": "TS"/g' | sort
SELECT format('SELECT %L || ''|'' || row_to_json(x)::text FROM %I.%I x', tablename, schemaname, tablename)
FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename
\gexec
SQL
  }
  link_seed() {
    if [[ $1 == 1 ]]; then
      psql_q "insert into factory_projects (id, org_id, created_by, name, created_at, updated_at) values ('a7000000-0000-4000-8000-000000000001', 'org_oracle', 'user_oracle', 'Oracle linked', now(), now()) on conflict do nothing" >/dev/null
      psql_q "insert into source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, provider_metadata, created_at) values ('b7000000-0000-4000-8000-000000000001', 'github', 'org_oracle', 'user_oracle', '42', '{}', now()) on conflict do nothing" >/dev/null
      psql_q "insert into source_control_repositories (id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at) values ('c7000000-0000-4000-8000-000000000001', 'b7000000-0000-4000-8000-000000000001', '99', 'octo/repo', 'main', '{}', now(), now()) on conflict do nothing" >/dev/null
      psql_q "insert into factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) values ('d7000000-0000-4000-8000-000000000001', 'a7000000-0000-4000-8000-000000000001', 'github', 'b7000000-0000-4000-8000-000000000001', 'user_oracle', now()) on conflict do nothing" >/dev/null
      psql_q "insert into factory_project_repositories (id, connection_id, repository_id, in_environment, position, created_at, updated_at) values ('e7000000-0000-4000-8000-000000000001', 'd7000000-0000-4000-8000-000000000001', 'c7000000-0000-4000-8000-000000000001', true, 0, now(), now()) on conflict do nothing" >/dev/null
    else
      psql_q "delete from factory_project_repositories where id = 'e7000000-0000-4000-8000-000000000001'" >/dev/null
      psql_q "delete from factory_project_source_control_connections where id = 'd7000000-0000-4000-8000-000000000001'" >/dev/null
    fi
  }
  gitlab_link_seed() {
    if [[ $1 != 0 ]]; then
      psql_q "insert into factory_projects (id, org_id, created_by, name, created_at, updated_at) values ('a8000000-0000-4000-8000-000000000001', 'org_gl_oracle', 'user_oracle', 'Oracle GitLab linked', now(), now()) on conflict do nothing" >/dev/null
      psql_q "insert into source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, provider_metadata, created_at) values ('b8000000-0000-4000-8000-000000000001', 'gitlab', 'org_gl_oracle', 'user_oracle', 'direct', '{\"host\":\"gitlab.example\"}', now()) on conflict do nothing" >/dev/null
      psql_q "insert into source_control_repositories (id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at) values ('c8000000-0000-4000-8000-000000000001', 'b8000000-0000-4000-8000-000000000001', '99', 'octo/repo', 'main', '{}', now(), now()) on conflict do nothing" >/dev/null
      psql_q "insert into factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) values ('d8000000-0000-4000-8000-000000000001', 'a8000000-0000-4000-8000-000000000001', 'gitlab', 'b8000000-0000-4000-8000-000000000001', 'user_oracle', now()) on conflict do nothing" >/dev/null
      psql_q "insert into factory_project_repositories (id, connection_id, repository_id, in_environment, position, created_at, updated_at) values ('e8000000-0000-4000-8000-000000000001', 'd8000000-0000-4000-8000-000000000001', 'c8000000-0000-4000-8000-000000000001', true, 0, now(), now()) on conflict do nothing" >/dev/null
      psql_q "insert into intake_org_settings (id, org_id, config, created_at, updated_at) values ('f8000000-0000-4000-8000-000000000001', 'org_gl_oracle', '{\"gitlab\":{\"enabled\":false,\"sourceIds\":null}}', now(), now()) on conflict (org_id) do update set config = EXCLUDED.config, updated_at = now()" >/dev/null
      if [[ $1 == 2 || $1 == 3 ]]; then
        local host=gitlab.example source_id
        [[ $1 != 3 ]] || host=127.0.0.1:44123
        source_id="gitlab-project:$(printf '{"version":2,"host":"%s","projectId":"99"}' "$host" | openssl base64 -A | tr '+/' '-_' | tr -d '=')"
        psql_q "UPDATE source_control_installations SET provider_metadata=jsonb_build_object('host','$host'::text) WHERE id='b8000000-0000-4000-8000-000000000001'" >/dev/null
        psql_q "UPDATE intake_org_settings SET config=jsonb_build_object('gitlab',jsonb_build_object('enabled',true,'sourceIds',jsonb_build_array('$source_id'::text))) WHERE org_id='org_gl_oracle';
          INSERT INTO intake_source_subscriptions(id,org_id,integration_id,source_id,factory_project_id,created_at,updated_at)
          VALUES(gen_random_uuid(),'org_gl_oracle','gitlab','$source_id','a8000000-0000-4000-8000-000000000001',now(),now()) ON CONFLICT DO NOTHING" >/dev/null
      fi
    else
      psql_q "delete from factory_project_repositories where id = 'e8000000-0000-4000-8000-000000000001'" >/dev/null
    fi
  }
  start_fixture() {
    socat "OPENSSL-LISTEN:443,bind=127.0.0.1,reuseaddr,fork,cert=$LAB/leaf.pem,key=$LAB/leaf-key.pem,verify=0" \
      "EXEC:$LAB/driver/debug/github_api_fixture" >"$LAB/fixture.log" 2>&1 &
    fixture=$!
    local deadline=$((SECONDS + 20))
    until [[ $(curl -s --max-time 2 --cacert "$LAB/ca.pem" -o /dev/null -w '%{http_code}' https://api.github.com/repos/o/r/collaborators/octocat/permission) == 200 ]]; do
      kill -0 "$fixture" || { cat "$LAB/fixture.log" >&2; return 1; }
      (( SECONDS < deadline )) || { cat "$LAB/fixture.log" >&2; return 1; }
      sleep .2
    done
  }
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 90))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST="$LAB/pgsock" PGUSER=factory DATABASE_URL="$db_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 NODE_EXTRA_CA_CERTS="$LAB/ca.pem" FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=oracle-local-only GITHUB_APP_WEBHOOK_SECRET=$SECRET GITHUB_APP_ID=1 GITHUB_APP_CLIENT_ID=oracle-client GITHUB_APP_CLIENT_SECRET=oracle-client-secret GITHUB_APP_SLUG=factory-oracle GITHUB_APP_PRIVATE_KEY="$(cat "$LAB/app-key.pem")" GITLAB_ACCESS_TOKEN=oracle-gitlab-token GITLAB_BASE_URL=http://127.0.0.1:44123 GITLAB_WEBHOOK_SECRET=$GITLAB_SECRET MASTRACODE_GITHUB_AUTHORIZED_BOTS="$AUTHORIZED_BOTS" PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" DATABASE_URL="$db_url" SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_GITHUB_CA_FILE="$LAB/ca.pem" GITHUB_APP_WEBHOOK_SECRET=$SECRET GITHUB_APP_ID=1 GITHUB_APP_CLIENT_ID=oracle-client GITHUB_APP_CLIENT_SECRET=oracle-client-secret GITHUB_APP_SLUG=factory-oracle GITHUB_APP_PRIVATE_KEY="$(cat "$LAB/app-key.pem")" GITLAB_ACCESS_TOKEN=oracle-gitlab-token GITLAB_BASE_URL=http://127.0.0.1:44123 GITLAB_WEBHOOK_SECRET=$GITLAB_SECRET MASTRACODE_GITHUB_AUTHORIZED_BOTS="$AUTHORIZED_BOTS" FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2; return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }
  start_fixture
  for kind in original native; do
    dropdb -h "$LAB/pgsock" -U factory --if-exists "$DB"
    createdb -h "$LAB/pgsock" -U factory "$DB"
    start_app "$kind"
    gitlab_link_seed 1
    stop_app
    start_app "$kind"
    psql_q "insert into integration_subscriptions (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at)
      values (gen_random_uuid(), 'github', 'org_oracle', 'change-request:42:99:7', 'sess_oracle', 'prj_oracle', 'thread_oracle', 'open',
      '{\"installationExternalId\":\"42\",\"projectRepositoryId\":\"prj_repo\",\"repositoryExternalId\":\"99\",\"repositorySlug\":\"octo/repo\",\"changeRequestId\":\"7\",\"ownerId\":\"user_oracle\",\"source\":\"manual\",\"subscribedByUserId\":null}', now(), now())" >/dev/null
    psql_q "insert into integration_subscriptions (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at)
      values (gen_random_uuid(), 'github', 'org_oracle', 'change-request:42:99:7', NULL, NULL, NULL, 'open',
      '{\"installationExternalId\":\"42\",\"repositoryExternalId\":\"99\",\"changeRequestId\":\"7\",\"source\":\"manual\"}', now(), now())" >/dev/null
    local name event action linked sender comment body sig status before after
    : >"$LAB/$kind.out"
    while IFS='|' read -r name event action linked sender comment; do
      body=$(jq -nc --arg action "$action" --arg event "$event" --arg sender "${sender:-octocat}" --arg comment "${comment:-}" '{action:$action,installation:{id:42},repository:{id:99,full_name:"octo/repo"},sender:{login:$sender,type:(if ($sender | endswith("[bot]")) then "Bot" else "User" end)},issue:(if $event=="issues" then {number:7,title:"oracle issue",body:"please look",html_url:"https://github.com/octo/repo/issues/7"} else {number:7,pull_request:{url:"x"}} end),pull_request:{number:7,html_url:"https://github.com/octo/repo/pull/7",merged:true},comment:{body:($comment|if .=="" then "please look" else . end),html_url:"https://github.com/octo/repo/pull/7#c"}}')
      sig="sha256=$(printf '%s' "$body" | openssl dgst -sha256 -hmac "$SECRET" | awk '{print $NF}')"
      local broken=0
      link_seed "$(( ${linked:-0} >= 1 ? 1 : 0 ))"
      if [[ ${linked:-0} == 3 ]]; then
        psql -h "$LAB/pgsock" -U factory -d "$DB" -Xq -v ON_ERROR_STOP=1 -f "$(dirname "$SCRIPT")/webhook-intake-fixtures.sql" >/dev/null
      fi
      before=$LAB/$kind.$name.before; after=$LAB/$kind.$name.after
      snapshot >"$before"
      if [[ ${linked:-0} == 2 ]]; then
        psql_q "alter table factory_project_repositories rename to factory_project_repositories_parity_off" >/dev/null
        broken=1
      fi
      mark=$(wc -l <"$LAB/fixture.log")
      status=$(curl -sS --max-time 60 -X POST -o "$LAB/$kind.$name.body" -w '%{http_code}' -H "content-type: application/json" -H "x-github-event: $event" -H "x-github-delivery: delivery-$name" -H "x-hub-signature-256: $sig" --data-binary "$body" http://127.0.0.1:4127/web/github/webhook 2>/dev/null || true)
      if (( broken )); then psql_q "alter table factory_project_repositories_parity_off rename to factory_project_repositories" >/dev/null; fi
      snapshot >"$after"
      { printf '== %s status=%s\n' "$name" "$status"; cat "$LAB/$kind.$name.body"; printf '\n'; tail -n +$((mark+1)) "$LAB/fixture.log" | sed -n 's/^[0-9.]* fixture \([A-Z]*\) \(.*\)$/github \1 \2/p'; diff "$before" "$after" || true; } >>"$LAB/$kind.out"
    done <"$CASES"
    while IFS='|' read -r gname gkind gevent gtoken glink gsender gaction gnote; do
      if [[ $glink == 3 && -z $gitlab_fixture ]]; then
        "$LAB/gitlab-api" 44123 "$LAB/$kind.gitlab.log" &
        gitlab_fixture=$!
        curl -fsS --retry 5 --retry-connrefused --retry-delay 1 http://127.0.0.1:44123/health >/dev/null
      fi
      gitlab_link_seed "${glink:-0}"
      gbody=$(gitlab_body "$gkind" "${gsender:-octocat}" "${gnote:-}" "${gaction:-}")
      if [[ $glink == 3 ]]; then gbody=${gbody//gitlab.example/127.0.0.1:44123}; fi
      local -a gheaders=(-H "content-type: application/json")
      [[ $gevent == - ]] || gheaders+=(-H "x-gitlab-event: $gevent")
      case $gtoken in
        valid) gheaders+=(-H "x-gitlab-token: $GITLAB_SECRET") ;;
        bad) gheaders+=(-H "x-gitlab-token: not-the-secret") ;;
      esac
      gbefore=$LAB/$kind.$gname.before; gafter=$LAB/$kind.$gname.after
      snapshot >"$gbefore"
      gstatus=$(curl -sS --max-time 60 -X POST -o "$LAB/$kind.$gname.body" -w '%{http_code}' "${gheaders[@]}" --data-binary "$gbody" http://127.0.0.1:4127/web/gitlab/webhook 2>/dev/null || true)
      if [[ $glink == 2 || $glink == 3 ]]; then
        for attempt in {1..100}; do
          [[ $(psql_q "SELECT count(*) FROM factory_deferred_decisions WHERE org_id='org_gl_oracle' AND status IN ('leased','pending')") == 0 ]] && break
          sleep .1
        done
      fi
      snapshot >"$gafter"
      { printf '== %s status=%s\n' "$gname" "$gstatus"; cat "$LAB/$kind.$gname.body"; printf '\n'; diff "$gbefore" "$gafter" || true; } >>"$LAB/$kind.out"
    done <"$GITLAB_CASES"
    if [[ -n $gitlab_fixture ]]; then
      kill "$gitlab_fixture"
      wait "$gitlab_fixture" || true
      gitlab_fixture=''
    fi
    stop_app
  done
  diff -u "$LAB/original.out" "$LAB/native.out"; echo DIFF_EXIT=$?
  cat "$LAB/original.out"
}

if [[ ${1:-} == --inner ]]; then APP=$APP BINARY=$BINARY LAB=$LAB run_inner; exit; fi

APP_SRC=$(realpath -e -- "$1"); BINARY=$(realpath -e -- "$2")
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
LAB=$(mktemp -d /tmp/wh.XXXXXX); chmod 700 "$LAB"
mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
CARGO_TARGET_DIR="$LAB/driver" cargo build --quiet --locked --manifest-path "$(dirname "$SCRIPT")/../parity-harness-rs/Cargo.toml" --bin github_api_fixture
rustc --edition=2024 "$(dirname "$SCRIPT")/gitlab-issue-read-fixture.rs" -o "$LAB/gitlab-api"
rsync -a --exclude node_modules --exclude '.env*' --exclude pgdata --exclude tmp --exclude '*-db.*' --exclude '*-replay.*' --exclude '*.log' "$APP_SRC/" "$LAB/app/"
ln -s "$APP_SRC/node_modules" "$LAB/app/node_modules"
APP=$LAB/app
initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
openssl genrsa -out "$LAB/app-key.pem" 2048 2>/dev/null
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$LAB/ca-key.pem" -out "$LAB/ca.pem" -days 2 \
  -subj '/CN=Parity Lab CA' -addext 'basicConstraints=critical,CA:TRUE' 2>/dev/null
openssl req -newkey rsa:2048 -nodes -keyout "$LAB/leaf-key.pem" -out "$LAB/leaf.csr" -subj /CN=api.github.com 2>/dev/null
printf 'subjectAltName=DNS:api.github.com\nbasicConstraints=CA:FALSE\n' >"$LAB/leaf.ext"
openssl x509 -req -in "$LAB/leaf.csr" -CA "$LAB/ca.pem" -CAkey "$LAB/ca-key.pem" -CAcreateserial -out "$LAB/leaf.pem" -days 2 -extfile "$LAB/leaf.ext" 2>/dev/null
printf '127.0.0.1 localhost\n127.0.0.1 api.github.com\n' >"$LAB/hosts"
printf 'hosts: files dns\n' >"$LAB/nsswitch.conf"

bwrap --unshare-net --die-with-parent --ro-bind / / --bind "$LAB" "$LAB" --dev /dev --proc /proc -- \
  postgres -D "$LAB/pgdata" -k "$LAB/pgsock" -c listen_addresses= >"$LAB/pg.log" 2>&1 &
PG=$!
pg_stop() {
  [[ -n ${PG:-} ]] || return 0
  local pm
  pm=$(head -n1 "$LAB/pgdata/postmaster.pid" 2>/dev/null || true)
  if [[ $pm =~ ^[0-9]+$ ]] && [[ $(ps -o ppid= -p "$pm" 2>/dev/null | tr -d ' ') == "$PG" ]]; then
    if pg_ctl -D "$LAB/pgdata" stop -m fast -w -t 20 >/dev/null 2>&1; then
      wait "$PG" 2>/dev/null || true
      return 0
    fi
    echo "pg_stop: owned postmaster $pm ignored fast shutdown for 20s; sending KILL (lab DB is disposable)" >&2
    kill -KILL "$pm" 2>/dev/null || true
  fi
  kill -KILL "$PG" 2>/dev/null || true
  wait "$PG" 2>/dev/null || true
  exit 1
}
trap pg_stop EXIT
ready=0
for _ in $(seq 100); do
  if psql -v ON_ERROR_STOP=1 -h "$LAB/pgsock" -U factory -d postgres -Atqc 'select 1' >/dev/null 2>&1; then ready=1; break; fi
  sleep .2
done
(( ready )) || { cat "$LAB/pg.log" >&2; exit 1; }
pg_ctl status -D "$LAB/pgdata" >/dev/null || { cat "$LAB/pg.log" >&2; exit 1; }

mkdir -p "$LAB/tmp"
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --uid 0 --gid 0 --cap-add ALL \
  --ro-bind / / --bind "$LAB" "$LAB" --bind "$LAB/mastra" "$APP/.mastra" \
  --proc /proc --dev /dev \
  --ro-bind "$LAB/hosts" /etc/hosts --ro-bind "$LAB/nsswitch.conf" /etc/nsswitch.conf \
  --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" \
  /bin/bash "$SCRIPT" --inner
evidence=${TARGET_REAPER_ARTIFACT_DIR:?missing scratch evidence directory}
cp -- "$LAB/original.out" "$LAB/native.out" "$evidence"
printf 'Webhook comparison evidence: %s\n' "$evidence"
