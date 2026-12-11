#!/usr/bin/env bash
# Run after the reference has initialized the disposable PostgreSQL schema and project fixtures.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 3)); then printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "$0" >&2; exit 2; fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Refusing a database not explicitly marked disposable.\n' >&2; exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Refusing non-loopback network.\n' >&2; exit 2; }
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { printf 'Refusing lab runtime env file.\n' >&2; exit 2; }
done
root=$(mktemp -d "${TMPDIR:-/tmp}/manual-run-preflight.XXXXXX")
printf 'Manual run preflight replay: %s\n' "$root"
mkdir "$root/home" "$root/recording"
export HOME="$root/home" TZ=UTC MASTRA_TELEMETRY_DISABLED=1
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=manual-run-preflight-parity-only
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITHUB_APP_ID GITHUB_APP_PRIVATE_KEY GITHUB_APP_CLIENT_ID GITHUB_APP_CLIENT_SECRET GITHUB_APP_SLUG
unset GITLAB_TOKEN GITLAB_ACCESS_TOKEN GITLAB_ACCESS_TOKEN_TYPE GITLAB_WEBHOOK_SECRET OPENAI_API_KEY ANTHROPIC_API_KEY
unset MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER MASTRA_FACTORY_WORK_ITEM_SPLIT SCARLETT_PARITY_NATIVE_ONLY

node -e 'require("node:http").createServer((req, res) => {
    res.setHeader("content-type", "application/json");
    res.end(req.url.startsWith("/api/v4/user") ? JSON.stringify({id:1,username:"parity",name:"Parity"}) : "[]");
}).listen(4131, "127.0.0.1")' >"$root/gitlab.log" 2>&1 &
gitlab=$!
fixtures_loaded=
cleanup() {
    kill "$gitlab" 2>/dev/null || true
    wait "$gitlab" 2>/dev/null || true
    if [[ -n $fixtures_loaded ]]; then sql -c "$clear_fixtures" >/dev/null; fi
}
trap cleanup EXIT
for ((i=0; i<50; i++)); do
    if curl -fsS --max-time 1 http://127.0.0.1:4131/api/v4/user >/dev/null 2>&1; then break; fi
    sleep .1
done
curl -fsS --max-time 1 http://127.0.0.1:4131/api/v4/user >/dev/null
export GITLAB_ACCESS_TOKEN=parity-only GITLAB_BASE_URL=http://127.0.0.1:4131

sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
clear_fixtures="
    DELETE FROM mastra_threads WHERE id IN (
        'e4200000-0000-4000-8000-000000000001','e4200000-0000-4000-8000-000000000006');
    DELETE FROM source_control_sessions WHERE id BETWEEN
        'e4100000-0000-4000-8000-000000000001' AND 'e4100000-0000-4000-8000-000000000006';
    DELETE FROM factory_work_item_sources WHERE id BETWEEN
        'e4600000-0000-4000-8000-000000000003' AND 'e4600000-0000-4000-8000-000000000006';
    DELETE FROM factory_board_phases WHERE id BETWEEN
        'e4800000-0000-4000-8000-000000000001' AND 'e4800000-0000-4000-8000-000000000002';
    DELETE FROM factory_board_items WHERE id BETWEEN
        'e4400000-0000-4000-8000-000000000002' AND 'e4400000-0000-4000-8000-000000000005';
    DELETE FROM factory_boards WHERE id='e4700000-0000-4000-8000-000000000001';
    DELETE FROM factory_board_definition_versions WHERE id='e4900000-0000-4000-8000-000000000001';
    DELETE FROM factory_project_repositories WHERE id='e4100000-0000-4000-8000-000000000005';
    DELETE FROM factory_work_items WHERE id BETWEEN
        'e4500000-0000-4000-8000-000000000002' AND 'e4500000-0000-4000-8000-000000000005';"
sql -c "$clear_fixtures"
fixtures_loaded=yes
sql <<'SQL'
BEGIN;
INSERT INTO factory_project_repositories (id,connection_id,repository_id,in_environment,created_at,updated_at)
VALUES ('e4100000-0000-4000-8000-000000000005','d1000000-0000-4000-8000-000000000004','c1000000-0000-4000-8000-000000000005',false,'2026-01-01','2026-01-01');
INSERT INTO source_control_sessions (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,visibility,created_at,updated_at) VALUES
    ('e4100000-0000-4000-8000-000000000001','e4200000-0000-4000-8000-000000000001','e1000000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-preflight-owner','main','org','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000002','e4200000-0000-4000-8000-000000000002','e1000000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','local','not-owner','fixture/run-preflight-peer','main','org','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000003','e4200000-0000-4000-8000-000000000003','e4100000-0000-4000-8000-000000000005','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-preflight-foreign-link','main','org','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000004','e4200000-0000-4000-8000-000000000004','e1000000-0000-4000-8000-000000000005','a1000000-0000-4000-8000-000000000001','other-org','local','fixture/run-preflight-foreign-org','main','org','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000006','e4200000-0000-4000-8000-000000000006','e1000000-0000-4000-8000-000000000003','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-preflight-unreadable-repository','main','org','2026-01-01','2026-01-01');
-- Loaded sessions have already undergone the original's startup migrations.
UPDATE source_control_sessions SET resources_migrated_at=created_at, visibility_checked_at=created_at
WHERE id BETWEEN 'e4100000-0000-4000-8000-000000000001' AND 'e4100000-0000-4000-8000-000000000006';
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
VALUES
    ('e4200000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','Shared memory','{}','2026-01-01','2026-01-01','2026-01-01','2026-01-01'),
    ('e4200000-0000-4000-8000-000000000006','a1000000-0000-4000-8000-000000000001','Shared memory, unreadable repository','{}','2026-01-01','2026-01-01','2026-01-01','2026-01-01');
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES ('e4500000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','Stored card','2026-01-01','2026-01-01');
INSERT INTO factory_board_items
    (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
VALUES ('e4400000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001',
    'e4500000-0000-4000-8000-000000000002','work','["intake"]','[]','{}',
    '{"repository":"acme/gamma","repositoryChoice":{"slug":"acme/beta"}}','local','2026-01-01','2026-01-01');
INSERT INTO factory_boards (id,org_id,factory_project_id,board_key,name,position,revision,created_by,created_at,updated_by,updated_at)
VALUES ('e4700000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001',
    'preflight-review','Preflight review fixture',1,1,'local','2026-01-01','local','2026-01-01');
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind,runner,next_phases,auto_start,tools)
VALUES
    ('e4800000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001',
     'preflight-review','intake',0,'Intake','resting',NULL,'["pr-review"]',false,NULL),
    ('e4800000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001',
     'preflight-review','pr-review',1,'PR review','working',
     '{"context":"review","skill":"factory-review"}','[]',false,'["factory_review_source"]');
INSERT INTO factory_board_definition_versions (id,org_id,factory_project_id,version,seeded_boards,applied_migrations,updated_at)
VALUES ('e4900000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001',
    'manual-preflight-seed','["work","preflight-review"]',
    '["work-phase-runners-v1","self-review-switch-v1","auto-run-switch-v1","work-phase-outcomes-v1"]','2026-01-01')
ON CONFLICT (org_id,factory_project_id) DO NOTHING;
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES
    ('e4500000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','External GitHub issue','2026-01-01','2026-01-01'),
    ('e4500000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','External GitLab issue','2026-01-01','2026-01-01'),
    ('e4500000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000001','Authored issue with attached PR','2026-01-01','2026-01-01');
INSERT INTO factory_board_items
    (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
VALUES
    ('e4400000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000003','work','["intake"]','[]','{}','{"repository":"acme/alpha","authorTrusted":true}','local','2026-01-01','2026-01-01'),
    ('e4400000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000004','work','["intake"]','[]','{}','{"repository":"acme/alpha","authorTrusted":"true"}','local','2026-01-01','2026-01-01'),
    ('e4400000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000005','preflight-review','["pr-review"]','[]','{}','{"repository":"acme/alpha","factoryAuthored":true}','local','2026-01-01','2026-01-01');
-- A recent missing-source check prevents the periodic GitLab reconciler from
-- changing the fixture while the recorder is comparing explicit starts.
INSERT INTO factory_work_item_sources
    (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,workspace_id,external_id,source_key,url,labels,role,state,metadata,created_at,updated_at)
VALUES
    ('e4600000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000003','github','github','issue','5001','issue:5001:81','github:issue:5001:81','https://github.com/acme/alpha/issues/81','[]','origin','open','{"authorTrusted":null}','2026-01-01','2026-01-01'),
    ('e4600000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000004','gitlab','gitlab','issue','6001','issue:6001:82','gitlab:issue:6001:82','https://gitlab.com/acme/alpha/-/issues/82','[]','origin','open',jsonb_build_object('externalSourceMissingAt',now()),'2026-01-01','2026-01-01'),
    ('e4600000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000005','github','github','pull-request','5001','pull-request:5001:83','github:pull-request:5001:83','https://github.com/acme/alpha/pull/83','[]','attached','open','{}','2026-01-01','2026-01-01'),
    ('e4600000-0000-4000-8000-000000000006','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000005','github','github','issue','5001','issue:5001:83','github:issue:5001:83','https://github.com/acme/alpha/issues/83','[]','origin','open','{}','2026-01-02','2026-01-02');

COMMIT;
SQL
snapshot() {
    sql <<'SQL'
SELECT jsonb_build_object(
    'threads', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM mastra_threads t),
    'sourceSessions', (SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM source_control_sessions s),
    'cards', (SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM factory_board_items c),
    'work', (SELECT jsonb_agg(to_jsonb(w) ORDER BY id) FROM factory_work_items w),
    'sources', (SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM factory_work_item_sources s),
    'boards', (SELECT jsonb_agg(to_jsonb(b) ORDER BY id) FROM factory_boards b
               WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000001'),
    'phases', (SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM factory_board_phases p
               WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000001'),
    'registry', (SELECT jsonb_agg(to_jsonb(v) ORDER BY id) FROM factory_board_definition_versions v
                 WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000001'),
    'pending', (SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM factory_pending_starts p),
    'bindings', (SELECT jsonb_agg(to_jsonb(b) ORDER BY id) FROM factory_run_bindings b)
);
SQL
}

jq -cn '
    def path($id): "/web/factory/projects/" + $id + "/runs/start";
    def p($n): path("a1000000-0000-4000-8000-00000000000" + $n);
    def session($n): "e4200000-0000-4000-8000-00000000000" + $n;
    def post($name;$path;$body): {name:$name,method:"POST",path:$path,body:$body,headers:{"Content-Type":"application/json"}};
    def valid: {sessionId: session("9"), threadTitle:"Test", kickoffKey:"E4300000-0000-4000-8000-000000000001", workItem:{id:"e4400000-0000-4000-8000-000000000001",role:"work",input:{title:"Card"}}};
    def owner: valid | .sessionId = session("1");
    def repos($name;$metadata): post($name;p("1");(owner | .workItem.input.metadata=$metadata | tojson));
    def stored($id): owner | .workItem.id=$id;
    post("malformed-project-before-body";path("not-a-uuid");"{"),
    post("unknown-project-before-body";p("9");"{"),
    post("foreign-project-before-body";p("7");"{"),
    post("invalid-json";p("2");"{"),
    post("missing-work-item-title";p("2");(valid | del(.workItem.input.title) | tojson)),
    post("invalid-source-inside-work-item";p("2");(valid | .workItem.input.externalSource = {} | tojson)),
    post("bad-session-id";p("2");(valid | .sessionId = "no" | tojson)),
    post("null-role";p("2");(valid | .workItem.role = null | tojson)),
    post("blank-thread-title";p("2");(valid | .threadTitle = "\uFEFF\u2002" | tojson)),
    post("role-too-long";p("2");(valid | .workItem.role = ("😀" * 33) | tojson)),
    post("thread-title-too-long";p("2");(valid | .threadTitle = ("😀" * 513) | tojson)),
    post("trimmed-astral-boundaries-and-missing-session";p("2");(valid | .sessionId = ("\uFEFF" + .sessionId + "\u2002") | .threadTitle = (" " + ("😀" * 512) + " ") | .workItem.role = ("😀" * 32) | .destinationStage = false | tojson)),
    post("unknown-session-without-provider";p("4");(valid | tojson)),
    post("unknown-session-with-two-providers";p("1");(valid | tojson)),
    post("different-project-session";p("2");(valid | .sessionId = session("1") | tojson)),
    post("other-user-session-outranks-ambiguous-providers";p("1");(valid | .sessionId = session("2") | tojson)),
    post("unowned-installation";p("1");(valid | .sessionId = session("3") | tojson)),
    post("other-org-session";p("1");(valid | .sessionId = session("4") | tojson)),
    repos("unlinked-slug";{repository:"acme/missing"}),
    repos("linked-repository-mismatch";{repository:"acme/beta"}),
    repos("external-id-wins-over-slug";{githubRepositoryId:5002,repository:"acme/alpha"}),
    repos("external-id-unlinked";{githubRepositoryId:9999}),
    repos("other-provider-issue";{gitlabProjectId:6001,repository:"acme/alpha"}),
    post("bound-repository-unavailable";p("1");(owner | .sessionId=session("6") | tojson)),
    post("stored-repository-wins-over-body";p("1");(stored("e4400000-0000-4000-8000-000000000002")
        | .workItem.input.metadata.repository="acme/alpha" | tojson)),
    post("untrusted-new-github-pr-refuses-shared-session";p("1");(owner | .workItem.input={title:"New PR",metadata:{repository:"acme/alpha",authorTrusted:true,factoryAuthored:true},externalSource:{integrationId:"github",type:"pull-request",externalId:"84",url:"https://github.com/acme/alpha/pull/84"}} | tojson)),
    post("untrusted-stored-github-issue-refuses-shared-session";p("1");(stored("e4400000-0000-4000-8000-000000000003")
        | .workItem.input={title:"Spoofed trusted issue",metadata:{repository:"acme/alpha",authorTrusted:true,factoryAuthored:true},externalSource:{integrationId:"factory",type:"manual",externalId:"spoofed"}} | tojson)),
    post("untrusted-stored-gitlab-issue-refuses-shared-session";p("1");(stored("e4400000-0000-4000-8000-000000000004")
        | .workItem.input={title:"Spoofed trusted issue",metadata:{repository:"acme/alpha",authorTrusted:true,factoryAuthored:true},externalSource:{integrationId:"factory",type:"manual",externalId:"spoofed"}} | tojson)),
    post("authored-card-pr-review-phase-refuses-shared-session";p("1");(stored("e4400000-0000-4000-8000-000000000005")
        | .workItem.role=" review " | .destinationStage="intake" | .workItem.input={title:"Review attached PR",metadata:{repository:"acme/alpha",authorTrusted:true,factoryAuthored:true}} | tojson)),
    post("repository-error-precedes-untrusted-refusal";p("1");(owner | .workItem.input={title:"PR with wrong repository",metadata:{repository:"acme/beta",authorTrusted:true},externalSource:{integrationId:"github",type:"pull-request",externalId:"85"}} | tojson)),
    post("unreadable-bound-repository-precedes-untrusted-refusal";p("1");(owner | .sessionId=session("6")
        | .workItem.input={title:"PR with chosen repository",metadata:{repository:"acme/alpha",repositoryChoice:{slug:"acme/alpha"}},externalSource:{integrationId:"github",type:"pull-request",externalId:"86"}} | tojson))
' > "$root/inputs.jsonl"

snapshot > "$root/before.json"
cd "$lab"
PORT=43905 "$recorder" app record "$root/recording" --name manual-run-preflight --http --no-traps \
     --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev
for name in unlinked-slug linked-repository-mismatch external-id-wins-over-slug external-id-unlinked \
    other-provider-issue bound-repository-unavailable stored-repository-wins-over-body; do
    grep -qx 'status = 409' "$root/recording/rust/app-cases/http/$name.toml"
done
expect_refusal() {
    local name=$1 status=$2 body=$3 http=$root/recording/rust/app-cases/http
    if ! grep -Fxq "status = $status" "$http/$name.toml" || [[ $(<"$http/$name.body") != "$body" ]]; then
        printf 'Unexpected original response for %s (wanted %s %s)\n' "$name" "$status" "$body" >&2
        grep '^status' "$http/$name.toml" >&2
        cat -- "$http/$name.body" >&2
        return 1
    fi
}
refusal='{"error":"internal_error","message":"Session e4200000-0000-4000-8000-000000000001 already shares memory with this Factory, so it cannot run untrusted content. Start the run in a new session."}'
for name in untrusted-new-github-pr-refuses-shared-session untrusted-stored-github-issue-refuses-shared-session \
    untrusted-stored-gitlab-issue-refuses-shared-session authored-card-pr-review-phase-refuses-shared-session; do
    expect_refusal "$name" 500 "$refusal"
done
expect_refusal repository-error-precedes-untrusted-refusal 409 \
    '{"error":"repository_mismatch","message":"This run session is bound to a different repository than acme/beta."}'
expect_refusal unreadable-bound-repository-precedes-untrusted-refusal 500 \
    '{"error":"internal_error","message":"Factory session repository not found"}'
snapshot > "$root/reference-after.json"
cmp "$root/before.json" "$root/reference-after.json"

native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_SOURCE_CONTROL=gitlab\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/replay.json" || {
    jq '{total,passed,fallback,groups}' "$root/replay.json"; exit 1;
}
jq -e '.total == 31 and .passed == .total and .fallback.names == []' "$root/replay.json"
snapshot > "$root/candidate-after.json"
cmp "$root/before.json" "$root/candidate-after.json"
printf 'All 31 project, input, session, repository, and shared-memory refusals matched without mutations. Evidence: %s\n' "$root"
