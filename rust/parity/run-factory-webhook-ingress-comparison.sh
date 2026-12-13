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
    note-nonauthoring|note-authoring) gitlab_body note "$sender" "$note" "$action" | jq -c --arg branch "parity-${kind#note-}-branch" '.object_attributes += {id:15,url:"https://gitlab.example/octo/repo/-/merge_requests/7#note_15"} | .user={username:.user_username} | .merge_request += {state:"opened",source_branch:$branch,source_project_id:99}' ;;
    note-plain) gitlab_body note-authoring "$sender" "$note" "$action" | jq -c 'del(.user, .object_attributes.url) | .object_attributes.id=16' ;;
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
  seed_gitlab_session() {
    gitlab_link_seed 1
    psql -Xq -v ON_ERROR_STOP=1 -h "$LAB/pgsock" -U factory -d "$DB" <<'SQL'
INSERT INTO source_control_sessions(id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,title,visibility,created_at,updated_at)
VALUES(gen_random_uuid(),'gl-sess','e8000000-0000-4000-8000-000000000001','a8000000-0000-4000-8000-000000000001','org_gl_oracle','user_oracle','feature/session','main','Subscriber','private',now(),now());
INSERT INTO mastra_threads(id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES('gl-sess','gl-sess','Subscriber','{"factorySessionId":"gl-sess"}',now(),now());
INSERT INTO integration_subscriptions(id,integration_id,org_id,target_key,session_id,resource_id,thread_id,status,data,created_at,updated_at)
VALUES(gen_random_uuid(),'gitlab','org_gl_oracle','change-request:gitlab:gitlab.example:99:7','gl-sess','gl-sess','gl-sess','open','{"host":"gitlab.example","projectId":"99","projectPath":"octo/repo","projectRepositoryId":"e8000000-0000-4000-8000-000000000001","installationExternalId":"direct","changeRequestId":"7","ownerId":"user_oracle","source":"gitlab","subscribedByUserId":"user_oracle"}',now(),now());
SQL
  }
  gitlab_session_state() {
    psql -v ON_ERROR_STOP=1 -XqAt -h "$LAB/pgsock" -U factory -d "$DB" <<'SQL'
SELECT jsonb_build_object(
  'subscriptionStatus', (SELECT status FROM integration_subscriptions WHERE integration_id='gitlab' AND org_id='org_gl_oracle' AND session_id='gl-sess' AND thread_id='gl-sess'),
  'intakeEnabled', COALESCE((SELECT (config#>>'{gitlab,enabled}')::boolean FROM intake_org_settings WHERE org_id='org_gl_oracle'),FALSE),
  'notifications', COALESCE((
    SELECT jsonb_agg(jsonb_build_object(
      'kind',n.kind,'status',n.status,'priority',n.priority,'summary',n.summary,
      'reason',n."deliveryReason",'attempts',n."deliveryAttempts",'count',n."coalescedCount",
      'timestamps',n."deliverAtZ" IS NOT NULL AND n."summaryAtZ" IS NOT NULL AND n."deliveredAt" IS NOT NULL,
      'sourceId',n."sourceId",'dedupeKey',n."dedupeKey",'coalesceKey',n."coalesceKey",
      'event',n.metadata->>'event','action',n.metadata->>'action','repository',n.metadata->>'repository',
      'mergeRequestIid',n.metadata->>'mergeRequestIid','deliveryId',n.metadata->>'deliveryId','targetUrl',n.metadata->>'targetUrl',
      'payloadAction',n.payload#>>'{object_attributes,action}','payloadUser',n.payload#>>'{user,username}',
      'payloadProjectId',n.payload#>>'{project,id}','payloadPath',n.payload#>>'{project,path_with_namespace}',
      'linked',COALESCE(s.message_id=s.signal_id AND s.signal_id=n."deliveredSignalId" AND s.record_id=n.id AND s.attribute_id=n.id,FALSE),
      'signalText',s.signal_text,'signalAttributes',s.signal_attributes,'signalMetadata',s.signal_metadata
    ) ORDER BY n."createdAt",n.id)
    FROM mastra_notifications n
    LEFT JOIN LATERAL (
      SELECT m.id AS message_id, m.content::jsonb#>>'{metadata,signal,id}' AS signal_id,
             m.content::jsonb#>>'{metadata,signal,attributes,id}' AS attribute_id,
             m.content::jsonb#>>'{metadata,signal,metadata,notification,recordId}' AS record_id,
             m.content::jsonb#>>'{parts,0,text}' AS signal_text,
             (m.content::jsonb#>'{metadata,signal,attributes}') - 'id' AS signal_attributes,
             (m.content::jsonb#>'{metadata,signal,metadata}') #- '{notification,recordId}' AS signal_metadata
      FROM mastra_messages m
      WHERE m.thread_id=n."threadId" AND m.role='signal'
        AND m.content::jsonb#>>'{metadata,signal,id}'=n."deliveredSignalId"
      LIMIT 1
    ) s ON TRUE
    WHERE n.source='gitlab' AND n."threadId"='gl-sess'
  ),'[]'::jsonb),
  'credentialErrors', COALESCE((
    SELECT jsonb_agg(jsonb_build_object('name',e.parsed#>>'{parts,0,error,name}','message',e.parsed#>>'{parts,0,error,message}') ORDER BY e.created_at)
    FROM (
      SELECT m.content::jsonb AS parsed,m."createdAt" AS created_at
      FROM mastra_messages m WHERE m.thread_id='gl-sess' AND m.role='assistant'
    ) e
    WHERE e.parsed#>>'{parts,0,error,name}'='ProviderAuthRequiredError'
  ),'[]'::jsonb)
)::text;
SQL
  }
  post_gitlab_session_event() {
    local name=$1 body=$2
    local status
    status=$(curl -sS --max-time 60 -X POST -o "$LAB/$kind.$name.body" -w '%{http_code}' \
      -H 'content-type: application/json' -H 'x-gitlab-event: Merge Request Hook' \
      -H "x-gitlab-token: $GITLAB_SECRET" --data-binary "$body" \
      http://127.0.0.1:4127/web/gitlab/webhook 2>/dev/null || true)
    [[ $status == 202 ]] || { cat "$LAB/$kind.$name.body" >&2; return 1; }
  }
  assert_gitlab_session_state() {
    local name=$1 expected_status=$2 expected_count=$3 expected_errors=$4 action=$5 kind_name=$6 expected_text=$7
    local observed=''
    for attempt in {1..100}; do
      observed=$(gitlab_session_state)
      if jq -e --arg status "$expected_status" --argjson count "$expected_count" \
        --argjson errors "$expected_errors" --arg action "$action" --arg kind "$kind_name" \
        --arg text "$expected_text" '
        .subscriptionStatus==$status and .intakeEnabled==false and (.notifications|length)==$count and (.credentialErrors|length)==$errors and
        all(.credentialErrors[]; .name=="ProviderAuthRequiredError" and .message=="No usable openai credential is available for openai/gpt-5.6-sol. This Factory uses personal credentials only, so organization credentials don\u0027t apply. Connect the provider, then try again.") and
        all(.notifications[]; .priority!="low" and .linked and .timestamps and .attempts==0 and .count==1 and .coalesceKey=="gitlab:gitlab.example:99:merge-request:7" and
          .dedupeKey==(.sourceId+":gl-sess:gl-sess") and .deliveryId==.sourceId and .status=="delivered" and
          .payloadUser=="alice" and .signalAttributes.source=="gitlab" and .signalAttributes.kind==.kind and
          .signalAttributes.type==.kind and .signalAttributes.status=="delivered" and
          .event=="Merge Request Hook" and .repository=="octo/repo" and .mergeRequestIid=="7" and
          .payloadProjectId=="99" and .payloadPath=="octo/repo" and
          .signalMetadata.event=="Merge Request Hook" and .signalMetadata.action==.action and
          .signalMetadata.repository=="octo/repo" and .signalMetadata.mergeRequestIid==7 and
          .signalMetadata.notification.signal=="notification") and
        (if $action=="suppressed" then true else
          ([.notifications[]|select(.action==$action and .kind==$kind)]|length)==1 and
          ([.notifications[]|select(.action==$action and .kind==$kind)][0] as $n |
            $n.summary==$text and $n.signalText==$text and $n.payloadAction==$action and
            $n.targetUrl=="https://gitlab.example/octo/repo/-/merge_requests/7" and
            $n.signalMetadata.targetUrl==$n.targetUrl and $n.signalMetadata.deliveryId==$n.deliveryId and
            $n.signalMetadata.notification.signal=="notification")
        end)
      ' <<<"$observed" >/dev/null 2>&1; then
        printf '== gitlab-session %s status=202\n%s\n' "$name" "$observed" >>"$LAB/$kind.out"
        return 0
      fi
      sleep .1
    done
    printf 'GitLab session parity check failed at %s: %s\n' "$name" "$observed" >&2
    return 1
  }
  verify_idle_summary() {
    local body observed deadline
    psql_q "UPDATE integration_subscriptions SET status='open'
      WHERE integration_id='gitlab' AND org_id='org_gl_oracle' AND thread_id='gl-sess'" >/dev/null
    body=$(gitlab_body mr-reopen alice '' update)
    while (( 10#$(date +%S) >= 55 )); do sleep 1; done
    post_gitlab_session_event edit "$body"
    post_gitlab_session_event repeated-edit "$body"
    deadline=$((SECONDS+75))
    until [[ $(psql_q "SELECT count(*) FROM mastra_messages WHERE thread_id='gl-sess' AND type='notification-summary'") == 1 &&
             $(psql_q "SELECT count(*) FROM mastra_schedules WHERE id='__mastra_notification_dispatch'") == 0 ]]; do
      ((SECONDS < deadline)) || { echo "$kind idle summary did not settle" >&2; return 1; }
      sleep 1
    done
    observed=$(psql -XqAt -v ON_ERROR_STOP=1 -h "$LAB/pgsock" -U factory -d "$DB" <<'SQL'
SELECT jsonb_build_object(
  'status',n.status,'priority',n.priority,'reason',n."deliveryReason",'count',n."coalescedCount",
  'attempts',n."deliveryAttempts",'due',n."summaryAt" IS NOT NULL OR n."deliverAt" IS NOT NULL,
  'delivered',n."deliveredSignalId" IS NOT NULL,'text',m.content::jsonb#>>'{parts,0,text}',
  'attributes',m.content::jsonb#>'{metadata,signal,attributes}',
  'linked',m.id=m.content::jsonb#>>'{metadata,signal,id}'
    AND m.content::jsonb#>'{metadata,signal,metadata,notificationIds}'=jsonb_build_array(n.id)
    AND m.content::jsonb#>'{metadata,signal,metadata,notification,notificationIds}'=jsonb_build_array(n.id)
    AND m.content::jsonb#>'{metadata,signal,metadata,notificationSummary,notificationIds}'=jsonb_build_array(n.id),
  'replies',(SELECT count(*) FROM mastra_messages WHERE thread_id=n."threadId" AND role='assistant'))
FROM mastra_notifications n JOIN mastra_messages m ON m.id=n."summarySignalId" AND m.thread_id=n."threadId"
WHERE n."threadId"='gl-sess' AND n.kind='pull-request-edited' AND m.type='notification-summary';
SQL
    )
    jq -es 'length==1 and .[0]=={"status":"pending","priority":"low","reason":"idle-low-summary",
      "count":2,"attempts":0,"due":false,"delivered":false,"text":"gitlab: 1","linked":true,
      "attributes":{"pending":1,"priority":"low"},"replies":3}' <<<"$observed" >/dev/null ||
      { echo "$kind unexpected idle summary: $observed" >&2; return 1; }
    printf '== gitlab-session repeated-edit status=202\n%s\n' "$observed" >>"$LAB/$kind.out"
  }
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
      if [[ $gname == gl-note-mr-authoring ]]; then
        psql_q "UPDATE factory_board_items b SET sessions=jsonb_build_object('work',jsonb_build_object(
          'sessionId','gl-author','threadId','gl-author','branch','parity-authoring-branch','startedBy','user_oracle'))
          FROM factory_work_item_sources s WHERE b.org_id='org_gl_oracle' AND s.org_id=b.org_id
          AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.work_item_id
          AND s.url='https://127.0.0.1:44123/octo/repo/-/issues/7';
          UPDATE factory_board_versions SET version=gen_random_uuid()::text WHERE org_id='org_gl_oracle'" >/dev/null
      fi
      gbody=$(gitlab_body "$gkind" "${gsender:-octocat}" "${gnote:-}" "${gaction:-}")
      if [[ $glink == 3 ]]; then gbody=${gbody//gitlab.example/127.0.0.1:44123}; fi
      local -a gheaders=(-H "content-type: application/json")
      if [[ $gkind == @(note-authoring|note-nonauthoring|note-plain) ]]; then
        gheaders+=(-H "x-gitlab-webhook-uuid: $gkind")
      fi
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
      if [[ $gkind == @(note-authoring|note-nonauthoring|note-plain) ]]; then
        [[ $gstatus == 202 ]]
        local expected_type=issue
        [[ $gkind != note-nonauthoring ]] || expected_type=pull-request
        [[ $(psql_q "SELECT count(*) FROM factory_rule_ingress i
          JOIN factory_board_items b ON b.org_id=i.org_id AND b.factory_project_id=i.factory_project_id AND b.id::text=i.result->>'itemId'
          JOIN factory_work_item_sources s ON s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.work_item_id
          LEFT JOIN factory_deferred_decisions d ON d.org_id=i.org_id AND d.factory_project_id=i.factory_project_id
            AND d.idempotency_key=i.identity||':address-merge-request-comment'
          WHERE i.org_id='org_gl_oracle' AND i.identity='gitlab:99:$gkind' AND s.source_type='$expected_type'
            AND CASE WHEN s.source_type='issue' THEN d.work_item_id=b.id::text AND d.status='succeeded'
                AND d.decision=i.result->'decisions'->0 ELSE d.id IS NULL END") == 1 ]]
      fi
      snapshot >"$gafter"
      { printf '== %s status=%s\n' "$gname" "$gstatus"; cat "$LAB/$kind.$gname.body"; printf '\n'; diff "$gbefore" "$gafter" || true; } >>"$LAB/$kind.out"
    done <"$GITLAB_CASES"
    seed_gitlab_session
    session_body=$(gitlab_body mr-close alice '' close)
    post_gitlab_session_event close "$session_body"
    assert_gitlab_session_state close closed 1 1 close pull-request-closed 'alice closed the merge request on octo/repo!7'
    duplicate_body=${session_body/2026-01-02T00:00:00Z/2026-01-03T00:00:00Z}
    post_gitlab_session_event duplicate-closed "$duplicate_body"
    assert_gitlab_session_state duplicate-closed closed 1 1 suppressed '' ''
    session_body=$(gitlab_body mr-reopen alice '' reopen)
    post_gitlab_session_event reopen "$session_body"
    assert_gitlab_session_state reopen open 2 2 reopen pull-request-reopened 'alice reopened the merge request on octo/repo!7'
    session_body=$(gitlab_body mr-merge alice '' merge)
    post_gitlab_session_event merge "$session_body"
    assert_gitlab_session_state merge merged 3 3 merge pull-request-merged 'alice merged the merge request on octo/repo!7'
    verify_idle_summary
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
unset PGPORT
mkdir -p "$LAB/home" "$LAB/mc" "$LAB/pgsock" "$LAB/mastra"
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
  --ro-bind / / --bind "$LAB" "$LAB" --bind "$LAB/mc" /tmp/mc --bind "$LAB/mastra" "$APP/.mastra" \
  --proc /proc --dev /dev \
  --ro-bind "$LAB/hosts" /etc/hosts --ro-bind "$LAB/nsswitch.conf" /etc/nsswitch.conf \
  --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" \
  /bin/bash "$SCRIPT" --inner
evidence=${TARGET_REAPER_ARTIFACT_DIR:?missing scratch evidence directory}
cp -- "$LAB/original.out" "$LAB/native.out" "$evidence"
printf 'Webhook comparison evidence: %s\n' "$evidence"
