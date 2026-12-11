#!/usr/bin/env bash
# Run after the reference has initialized the disposable PostgreSQL schema and project fixtures.
# Fresh create and same-kickoff replay share one server, so the replay observes the first start's binding.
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
root=$(mktemp -d "$lab/manual-run-start.XXXXXX")
printf 'Manual run start replay: %s\n' "$root"
mkdir "$root/home" "$root/recording"
export HOME="$root/home" TZ=UTC MASTRA_TELEMETRY_DISABLED=1
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=manual-run-start-parity-only
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITHUB_APP_ID GITHUB_APP_PRIVATE_KEY GITHUB_APP_CLIENT_ID GITHUB_APP_CLIENT_SECRET GITHUB_APP_SLUG
unset GITLAB_TOKEN GITLAB_ACCESS_TOKEN GITLAB_ACCESS_TOKEN_TYPE GITLAB_WEBHOOK_SECRET OPENAI_API_KEY ANTHROPIC_API_KEY
unset MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER MASTRA_FACTORY_WORK_ITEM_SPLIT SCARLETT_PARITY_NATIVE_ONLY

node -e 'require("node:http").createServer((req, res) => {
    res.setHeader("content-type", "application/json");
    res.end(req.url.startsWith("/api/v4/user") ? JSON.stringify({id:1,username:"parity",name:"Parity"}) : "[]");
}).listen(4131, "127.0.0.1")' >"$root/gitlab.log" 2>&1 &
gitlab=$!
cleanup() {
    kill "$gitlab" 2>/dev/null || true
    wait "$gitlab" 2>/dev/null || true
}
trap cleanup EXIT
for ((i=0; i<50; i++)); do
    if curl -fsS --max-time 1 http://127.0.0.1:4131/api/v4/user >/dev/null 2>&1; then break; fi
    sleep .1
done
curl -fsS --max-time 1 http://127.0.0.1:4131/api/v4/user >/dev/null
export GITLAB_ACCESS_TOKEN=parity-only GITLAB_BASE_URL=http://127.0.0.1:4131

sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
# The run owns one fresh session and thread; the start route mints its card and binding.
sql <<'SQL'
BEGIN;
INSERT INTO source_control_sessions (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,visibility,created_at,updated_at,resources_migrated_at,visibility_checked_at) VALUES
    ('e4100000-0000-4000-8000-000000000007','e4200000-0000-4000-8000-000000000007','e1000000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-start-manual','main','org','2026-01-01','2026-01-01','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000008','e4200000-0000-4000-8000-000000000008','e1000000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-start-unloaded','main','org','2026-01-01','2026-01-01','2026-01-01','2026-01-01');
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
VALUES ('e4200000-0000-4000-8000-000000000007','a1000000-0000-4000-8000-000000000001','Manual start','{}','2026-01-01','2026-01-01','2026-01-01','2026-01-01'),
    ('e4200000-0000-4000-8000-000000000008','a1000000-0000-4000-8000-000000000001','Unloaded start','{}','2026-01-01','2026-01-01','2026-01-01','2026-01-01');
INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000071','local',NULL,'openai','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,'2026-01-01','2026-01-01');
COMMIT;
SQL


jq -cn '
    def project: "/web/factory/projects/a1000000-0000-4000-8000-000000000001";
    def post($name;$body): {name:$name,method:"POST",path:(project+"/runs/start"),body:$body,headers:{"Content-Type":"application/json"}};
    def load($name): {name:$name,method:"GET",path:(project+"/boards"),headers:{}};
    def start: {sessionId: "e4200000-0000-4000-8000-000000000007", threadTitle:"Manual start", kickoffKey:"e4300000-0000-4000-8000-000000000007", workItem:{id:"e4400000-0000-4000-8000-000000000006",role:"work",input:{title:"Manual start card",metadata:{repository:"acme/alpha"}}}};
    def unloaded: {sessionId: "e4200000-0000-4000-8000-000000000008", threadTitle:"Unloaded start", kickoffKey:"e4300000-0000-4000-8000-000000000008", workItem:{id:"e4400000-0000-4000-8000-000000000008",role:"work",input:{title:"Unloaded start card",metadata:{repository:"acme/alpha"}}}};
    post("unloaded-create"; (unloaded | tojson)),
    load("board-load"),
    post("fresh-create"; (start | tojson)),
    post("replay-same-kickoff"; (start | tojson))
' > "$root/inputs.jsonl"

cat > "$root/db-state.sql" <<'SQL'
SELECT jsonb_build_object(
    'threads', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM mastra_threads t),
    'sourceSessions', (SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM source_control_sessions s),
    'cards', (SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM factory_board_items c),
    'work', (SELECT jsonb_agg(to_jsonb(w) ORDER BY id) FROM factory_work_items w),
    'pending', (SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM factory_pending_starts p),
    'bindings', (SELECT jsonb_agg(to_jsonb(b) ORDER BY id) FROM factory_run_bindings b)
);
SQL

cd "$lab"
PORT=43906 "$recorder" app record "$root/recording" --name manual-run-start --http --no-traps \
     --inputs "$root/inputs.jsonl" --normalize uuids --normalize timestamps \
     --db-dump "psql \"$DATABASE_URL\" -XAtq -f $root/db-state.sql" \
     --ready 'GET /health' --ready-timeout 120 -- env MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev
http=$root/recording/rust/app-cases/http
grep -Fxq 'status = 202' "$http/unloaded-create.toml"
grep -Fxq 'status = 202' "$http/fresh-create.toml"
grep -Fxq 'status = 202' "$http/replay-same-kickoff.toml"
grep -Fq '"kickoffStatus":"sent"' "$http/unloaded-create.body"
grep -Fq '"kickoffStatus":"sent"' "$http/fresh-create.body"
grep -Fq '"replayed":true' "$http/replay-same-kickoff.body"

native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_SOURCE_CONTROL=gitlab\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/replay.json" || {
    jq '{total,passed,fallback,groups}' "$root/replay.json"; exit 1;
}
jq -e '.total == 4 and .passed == .total and .fallback.names == []' "$root/replay.json"
test ! -e "$root/home/.local/share/mastracode/run-start-controller.journal"
printf 'Four kickoff starts matched the original, including an unloaded kickoff and same-kickoff replay. Evidence: %s\n' "$root"
