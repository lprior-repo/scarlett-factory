#!/usr/bin/env bash
set -euo pipefail
if (($# != 4)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The session-create replay requires the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
output=$(realpath -e -- "$2")
recorder=$(realpath -e -- "$3")
candidate=$(realpath -e -- "$4")
root=$(mktemp -d "$output/source-control-session-create-replay.XXXXXX")
mkdir -p "$root/home"
printf 'Source-control session-create replay: %s\n' "$root"
port=4158
origin=http://127.0.0.1:$port
repository=e1000000-0000-4000-8000-000000000001
gitlab_repository=e1000000-0000-4000-8000-000000000006
env_common=("PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 MASTRA_AUTO_REFRESH_PROVIDERS=false
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=scarlett-source-control)
psql_fixture() { psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/$1" >/dev/null; }
reset_fixture() {
    psql_fixture project-storage-fixtures.sql
    psql_fixture source-control-sessions-fixtures.sql
    psql "$expected_db" -Xq -v ON_ERROR_STOP=1 <<'SQL'
DELETE FROM mastra_messages WHERE id='session-migration-message';
DELETE FROM mastra_threads WHERE id IN ('sess-org','session-migration-pending','session-migration-peer');
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES
  ('sess-org','sess-org','Legacy','{"keep":true}',now(),now()),
  ('session-migration-pending','local','Interrupted','{"factorySessionId":"sess-org","factoryResourceMovePending":true}',now(),now()),
  ('session-migration-peer','another-user','Peer','{"factorySessionId":"sess-org"}',now(),now());
INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","resourceId")
  VALUES ('session-migration-message','sess-org','{}','user','text',now(),'sess-org');
SQL
}
stored_sessions() {
    psql "$expected_db" -XqAt -v ON_ERROR_STOP=1 -c "
      SELECT jsonb_build_array(session_id,project_repository_id,factory_project_id,org_id,user_id,
        branch,title,visibility,base_branch,resources_migrated_at IS NOT NULL,visibility_checked_at IS NOT NULL)
      FROM source_control_sessions ORDER BY session_id"
    psql "$expected_db" -XqAt -v ON_ERROR_STOP=1 <<'SQL'
SELECT jsonb_build_array(id,"resourceId",metadata::jsonb) FROM mastra_threads
  WHERE id IN ('sess-org','session-migration-pending','session-migration-peer') ORDER BY id;
SELECT jsonb_build_array(t.id,t."resourceId",t.metadata::jsonb) FROM mastra_threads t
  JOIN source_control_sessions s ON s.session_id=t.id ORDER BY t.id;
SELECT jsonb_build_array(id,"resourceId") FROM mastra_messages WHERE id='session-migration-message';
SQL
}
normalize_inputs() {
    jq -c --arg origin "$origin" '
      .[] | (if has("body") then .body |= (if type == "string" then . else tojson end) else . end)
      | .headers = (.headers // {} | with_entries(.value |= (if . == "ORIGIN" then $origin else . end)))
    '
}
normalize_inputs >"$root/inputs-both.jsonl" <<JSON
[
 {"name":"create-generated-id-default-branch","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"title":"  Fix   the\tlogin  "}},
 {"name":"create-empty-body-object","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{}},
 {"name":"create-private-visibility","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"visibility":"private","baseBranch":"main"}},
 {"name":"create-explicit-branch","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"branch":"user/session-explicit-branch","title":"x"}},
 {"name":"create-requested-id","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"sessionId":"52000000-0000-4000-8000-000000000001","title":"Requested"}},
 {"name":"create-requested-id-same-branch-answers-existing","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"sessionId":"52000000-0000-4000-8000-000000000001"}},
 {"name":"create-requested-id-other-branch-conflict","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"sessionId":"52000000-0000-4000-8000-000000000001","branch":"user/session-other"}},
 {"name":"create-requested-id-other-repository-conflict","method":"POST","path":"/web/source-control/projects/$gitlab_repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"sessionId":"52000000-0000-4000-8000-000000000001"}},
 {"name":"create-malformed-json","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":"{"},
 {"name":"create-array-body","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":"[]"},
 {"name":"create-null-body","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":"null"},
 {"name":"create-invalid-base-branch-type","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"baseBranch":5}},
 {"name":"create-invalid-base-branch-ref","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"baseBranch":"bad..ref"}},
 {"name":"create-invalid-session-id","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"sessionId":"not-a-uuid"}},
 {"name":"create-invalid-title-type","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"title":7}},
 {"name":"create-blank-title-normalises-null","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"title":"   "}},
 {"name":"create-invalid-visibility","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"visibility":"public"}},
 {"name":"create-invalid-branch-type","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"branch":true}},
 {"name":"create-invalid-branch-ref","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"branch":"has space"}},
 {"name":"create-missing-repository","method":"POST","path":"/web/source-control/projects/ffffffff-0000-4000-8000-000000000000/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{}},
 {"name":"create-malformed-repository-id","method":"POST","path":"/web/source-control/projects/not-a-uuid/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{}},
 {"name":"create-gitlab-repository-both-configured","method":"POST","path":"/web/source-control/projects/$gitlab_repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"title":"gitlab"}},
 {"name":"create-cross-origin-refused","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"http://evil.example","content-type":"application/json"},"body":{"title":"refused"}},
 {"name":"create-remote-host-auth-required","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"host":"example.invalid","origin":"ORIGIN","content-type":"application/json"},"body":{"title":"refused"}},
 {"name":"sessions-get-after-creates","method":"GET","path":"/web/source-control/projects/$repository/sessions","headers":{"accept":"application/json"}}
]
JSON
head -c 4718592 /dev/zero | tr '\0' a >"$root/big-title.txt"
jq -nc --arg origin "$origin" --arg path "/web/source-control/projects/$repository/sessions" --rawfile title "$root/big-title.txt" '
  {name: "create-body-over-4mib-accepted", method: "POST", path: $path,
   headers: {origin: $origin, "content-type": "application/json"},
   body: ("{\"title\":\"" + $title + "\"}")}' >>"$root/inputs-both.jsonl"
normalize_inputs >"$root/inputs-github.jsonl" <<JSON
[
 {"name":"create-gitlab-repository-github-only","method":"POST","path":"/web/source-control/projects/$gitlab_repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"title":"refused"}},
 {"name":"create-github-repository-github-only","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"title":"github"}}
]
JSON
run_pass() {
    local name=$1 source_control=$2 inputs=$3
    local -a env_pass=("SCARLETT_PARITY_SOURCE_CONTROL=$source_control" "GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token")
    if [[ $source_control == github,gitlab ]]; then
        env_pass+=("GITLAB_ACCESS_TOKEN=scarlett-parity-synthetic-gitlab-token")
    fi
    local total record_dir wrapper
    total=$(wc -l <"$inputs")
    record_dir=$root/recording-$name
    wrapper=$root/run-native-only-$name
    mkdir -p "$record_dir"
    printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_SOURCE_CONTROL=%s\nexec %q "$@"\n' \
        "$source_control" "$candidate" >"$wrapper"
    chmod +x "$wrapper"
    reset_fixture
    env -i "${env_common[@]}" "${env_pass[@]}" "$recorder" app record "$record_dir" --name source-control-session-create \
        --http --no-traps --port "$port" --inputs "$inputs" --ready 'GET /health' \
        --ready-timeout 180 --normalize uuids --normalize timestamps --json -- \
        npm --prefix "$lab" run dev >"$root/record-$name.json"
    if [[ $name == both ]]; then
        stored_sessions >"$root/original.sessions"
    fi
    reset_fixture
    env -i "${env_common[@]}" "${env_pass[@]}" "$recorder" app replay "$record_dir" --build "$wrapper" --json \
        >"$root/replay-$name.json" || {
        cat -- "$root/replay-$name.json" >&2
        exit 1
    }
    if [[ $name == both ]]; then
        stored_sessions >"$root/native.sessions"
        diff -u "$root/original.sessions" "$root/native.sessions"
    fi
    reset_fixture
    jq -e --argjson total "$total" '.total == $total and .passed == $total and .fallback.cases == 0' \
        "$root/replay-$name.json" >/dev/null
    printf 'Source-control session-create replay (%s) passed: %s/%s cases\n' "$name" "$total" "$total"
}
jq -c 'select(.method=="POST")' "$root/inputs-both.jsonl" >"$root/generated.jsonl"
jq -sc 'sort_by(.name) | to_entries[] | .key as $id | .value
    | if .method=="POST" and ((try (.body | fromjson | type) catch null) == "object") then
        .body |= (fromjson | .sessionId //= ("53000000-0000-4000-8000-" + ("000000000000" + ($id|tostring))[-12:]) | tojson)
      else . end' "$root/inputs-both.jsonl" >"$root/ordered.jsonl"
[[ $(wc -l <"$root/ordered.jsonl") == $(wc -l <"$root/inputs-both.jsonl") ]]
run_pass generated github,gitlab "$root/generated.jsonl"
run_pass both github,gitlab "$root/ordered.jsonl"
run_pass github-only github "$root/inputs-github.jsonl"
