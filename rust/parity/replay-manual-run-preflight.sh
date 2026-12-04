#!/usr/bin/env bash
# Run after the reference has initialized the disposable PostgreSQL schema and project fixtures.
set -euo pipefail
if (($# != 3)); then printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "$0" >&2; exit 2; fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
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
root=$(mktemp -d "$lab/manual-run-preflight.XXXXXX")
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
    DELETE FROM source_control_sessions WHERE id BETWEEN
        'e4100000-0000-4000-8000-000000000001' AND 'e4100000-0000-4000-8000-000000000006';
    DELETE FROM factory_project_repositories WHERE id='e4100000-0000-4000-8000-000000000005';
    DELETE FROM factory_board_items WHERE id='e4400000-0000-4000-8000-000000000002';
    DELETE FROM factory_work_items WHERE id='e4500000-0000-4000-8000-000000000002';"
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
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES ('e4500000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','Stored card','2026-01-01','2026-01-01');
INSERT INTO factory_board_items
    (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
VALUES ('e4400000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001',
    'e4500000-0000-4000-8000-000000000002','work','["intake"]','[]','{}',
    '{"repository":"acme/gamma","repositoryChoice":{"slug":"acme/beta"}}','local','2026-01-01','2026-01-01');
COMMIT;
SQL
snapshot() {
    sql <<'SQL'
SELECT jsonb_build_object(
    'threads', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM mastra_threads t),
    'sourceSessions', (SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM source_control_sessions s),
    'cards', (SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM factory_board_items c),
    'work', (SELECT jsonb_agg(to_jsonb(w) ORDER BY id) FROM factory_work_items w),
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
    post("stored-repository-wins-over-body";p("1");(owner | .workItem.id="e4400000-0000-4000-8000-000000000002"
        | .workItem.input.metadata.repository="acme/alpha" | tojson))
' > "$root/inputs.jsonl"

snapshot > "$root/before.json"
cd "$lab"
PORT=43905 "$recorder" app record "$root/recording" --name manual-run-preflight --http --no-traps \
    --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- npm run dev
for name in unlinked-slug linked-repository-mismatch external-id-wins-over-slug external-id-unlinked \
    other-provider-issue bound-repository-unavailable stored-repository-wins-over-body; do
    grep -qx 'status = 409' "$root/recording/rust/app-cases/http/$name.toml"
done
snapshot > "$root/reference-after.json"
cmp "$root/before.json" "$root/reference-after.json"

native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_SOURCE_CONTROL=gitlab\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/replay.json" || {
    jq '{total,passed,fallback,groups}' "$root/replay.json"; exit 1;
}
jq -e '.total == 25 and .passed == .total and .fallback.names == []' "$root/replay.json"
snapshot > "$root/candidate-after.json"
cmp "$root/before.json" "$root/candidate-after.json"
printf 'All 25 project, input, session, and repository refusals matched without mutations. Evidence: %s\n' "$root"
