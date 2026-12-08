#!/usr/bin/env bash
# Record source-control connection, settings and session routes against the original server, then
# replay the same requests against native Rust with Node off PATH. Covers GET/POST connections and
# GET/POST settings, including refusals, malformed input and effects visible after each write. A
# second pass with only GitHub configured proves session lookups honour the configured integrations.
set -euo pipefail
if (($# != 4)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The source-control replay requires the disposable Scarlett database.\n' >&2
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
root=$(mktemp -d "$output/source-control-replay.XXXXXX")
mkdir -p "$root/home"
printf 'Source-control replay: %s\n' "$root"
port=4157
origin=http://127.0.0.1:$port
project=a1000000-0000-4000-8000-000000000001
repository=e1000000-0000-4000-8000-000000000001
gitlab_repository=e1000000-0000-4000-8000-000000000006
installation=b1000000-0000-4000-8000-000000000001
env_common=("PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 MASTRA_AUTO_REFRESH_PROVIDERS=false
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=scarlett-source-control)
sql() { psql "$expected_db" -XAtq -v ON_ERROR_STOP=1 "$@"; }
# Reloads the storage fixture (DELETE+INSERT of its fixed ids) and drops connections created by
# POST cases, so the original recording and the native replay start from identical state.
reset_fixture() {
    psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/project-storage-fixtures.sql" >/dev/null
    psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/source-control-sessions-fixtures.sql" >/dev/null
    sql -c "DELETE FROM factory_project_source_control_connections WHERE id::text NOT LIKE 'd1000000-%'" >/dev/null
}
# Inputs are authored as JSON; a string body is sent verbatim (malformed JSON cases), an object is
# serialised. Origin headers mark mutations as same-origin local requests.
normalize_inputs() {
    jq -c --arg origin "$origin" '
      .[] | (if has("body") then .body |= (if type == "string" then . else tojson end) else . end)
      | .headers = (.headers // {} | with_entries(.value |= (if . == "ORIGIN" then $origin else . end)))
    '
}
normalize_inputs >"$root/inputs-both.jsonl" <<JSON
[
 {"name":"connections-get-ok","method":"GET","path":"/web/factory/projects/$project/source-control-connections","headers":{"accept":"application/json"}},
 {"name":"connections-get-missing-project","method":"GET","path":"/web/factory/projects/ffffffff-0000-4000-8000-000000000000/source-control-connections","headers":{"accept":"application/json"}},
 {"name":"connections-get-malformed-id","method":"GET","path":"/web/factory/projects/not-a-uuid/source-control-connections","headers":{"accept":"application/json"}},
 {"name":"connections-post-malformed-json","method":"POST","path":"/web/factory/projects/$project/source-control-connections","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":"{"},
 {"name":"sessions-get-ok","method":"GET","path":"/web/source-control/projects/$repository/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-gitlab-repository-both-configured","method":"GET","path":"/web/source-control/projects/$gitlab_repository/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-missing-repository","method":"GET","path":"/web/source-control/projects/ffffffff-0000-4000-8000-000000000000/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-malformed-id","method":"GET","path":"/web/source-control/projects/not-a-uuid/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-uuid-no-hyphens","method":"GET","path":"/web/source-control/projects/e1000000000040008000000000000001/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-uuid-braced-uppercase","method":"GET","path":"/web/source-control/projects/%7BE1000000-0000-4000-8000-000000000001%7D/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-uuid-33-digits","method":"GET","path":"/web/source-control/projects/e10000000000400080000000000000001/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-remote-host-auth-required","method":"GET","path":"/web/source-control/projects/$repository/sessions","headers":{"host":"example.invalid","accept":"application/json"}},
 {"name":"connections-post-missing-integration","method":"POST","path":"/web/factory/projects/$project/source-control-connections","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"installationId":"$installation"}},
 {"name":"connections-post-unknown-integration","method":"POST","path":"/web/factory/projects/$project/source-control-connections","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"integrationId":"no-such-integration","installationId":"$installation"}},
 {"name":"connections-post-missing-installation","method":"POST","path":"/web/factory/projects/$project/source-control-connections","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"integrationId":"github","installationId":"ffffffff-0000-4000-8000-000000000000"}},
 {"name":"connections-post-missing-project","method":"POST","path":"/web/factory/projects/ffffffff-0000-4000-8000-000000000000/source-control-connections","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"integrationId":"github","installationId":"$installation"}},
 {"name":"connections-post-success","method":"POST","path":"/web/factory/projects/$project/source-control-connections","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"integrationId":"github","installationId":"$installation"}},
 {"name":"connections-post-cross-origin-refused","method":"POST","path":"/web/factory/projects/$project/source-control-connections","headers":{"origin":"http://evil.example","content-type":"application/json"},"body":{"integrationId":"github","installationId":"$installation"}},
 {"name":"connections-get-after-post","method":"GET","path":"/web/factory/projects/$project/source-control-connections","headers":{"accept":"application/json"}},
 {"name":"settings-get-ok","method":"GET","path":"/web/source-control/projects/$repository/settings","headers":{"accept":"application/json"}},
 {"name":"settings-get-missing","method":"GET","path":"/web/source-control/projects/ffffffff-0000-4000-8000-000000000000/settings","headers":{"accept":"application/json"}},
 {"name":"settings-get-malformed-id","method":"GET","path":"/web/source-control/projects/not-a-uuid/settings","headers":{"accept":"application/json"}},
 {"name":"settings-post-malformed-json","method":"POST","path":"/web/source-control/projects/$repository/settings","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":"{"},
 {"name":"settings-post-invalid-field","method":"POST","path":"/web/source-control/projects/$repository/settings","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"setupCommand":5}},
 {"name":"settings-post-missing-repository","method":"POST","path":"/web/source-control/projects/ffffffff-0000-4000-8000-000000000000/settings","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"setupCommand":"echo nope"}},
 {"name":"settings-post-save","method":"POST","path":"/web/source-control/projects/$repository/settings","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"setupCommand":"npm ci","teardownCommand":"echo bye"}},
 {"name":"settings-get-after-post","method":"GET","path":"/web/source-control/projects/$repository/settings","headers":{"accept":"application/json"}},
 {"name":"settings-post-cross-origin-refused","method":"POST","path":"/web/source-control/projects/$repository/settings","headers":{"origin":"http://evil.example","content-type":"application/json"},"body":{"setupCommand":"echo refused"}}
]
JSON
# GitHub-only: GITLAB_ACCESS_TOKEN unset, so the original configures no GitLab integration
# (src/mastra/index.ts sourceControlIntegrations) and the GitLab repository must be refused.
normalize_inputs >"$root/inputs-github.jsonl" <<JSON
[
 {"name":"sessions-get-gitlab-repository-github-only","method":"GET","path":"/web/source-control/projects/$gitlab_repository/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-github-repository-github-only","method":"GET","path":"/web/source-control/projects/$repository/sessions","headers":{"accept":"application/json"}}
]
JSON
# Records the original under the given integration set, then replays native-only with Node off
# PATH and asserts every case passed with no fallback.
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
    env -i "${env_common[@]}" "${env_pass[@]}" "$recorder" app record "$record_dir" --name source-control-factory \
        --http --no-traps --port "$port" --inputs "$inputs" --ready 'GET /health' \
        --ready-timeout 60 --normalize uuids --normalize timestamps --json -- \
        npm --prefix "$lab" run dev >"$root/record-$name.json"
    reset_fixture
    env -i "${env_common[@]}" "${env_pass[@]}" "$recorder" app replay "$record_dir" --build "$wrapper" --json \
        >"$root/replay-$name.json" || {
        cat -- "$root/replay-$name.json" >&2
        exit 1
    }
    reset_fixture
    jq -e --argjson total "$total" '.total == $total and .passed == $total and .fallback.cases == 0' \
        "$root/replay-$name.json" >/dev/null
    printf 'Source-control replay (%s) passed: %s/%s cases\n' "$name" "$total" "$total"
}
run_pass both github,gitlab "$root/inputs-both.jsonl"
run_pass github-only github "$root/inputs-github.jsonl"
fault_env=("${env_common[@]}" "SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab" "GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token" "GITLAB_ACCESS_TOKEN=scarlett-parity-synthetic-gitlab-token")
fault_wrapper=$root/run-native-only-db-fault
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab\nexec %q "$@"\n' \
    "$candidate" >"$fault_wrapper"
chmod +x "$fault_wrapper"
# A project-lookup database fault is request-time, not fixture state: boot each server normally, rename
# the projects table once it answers, POST a connection, then restore the table. The original's status
# and body are the oracle; the native replay must match them byte for byte.
db_fault=$root/db-fault
mkdir -p "$db_fault"
fault_path=/web/factory/projects/$project/source-control-connections
fault_body=$(jq -cn --arg installation "$installation" '{integrationId:"github",installationId:$installation}')
fault_pid=
stop_fault_server() {
    if [[ -n $fault_pid ]]; then
        kill -TERM -- "-$fault_pid" 2>/dev/null || true
        wait "$fault_pid" 2>/dev/null || true
        fault_pid=
    fi
}
restore_projects() {
    sql -c "ALTER TABLE IF EXISTS factory_projects_parity_hidden RENAME TO factory_projects;" >/dev/null 2>&1 || true
}
trap 'stop_fault_server; restore_projects' EXIT
run_db_fault() {
    local label=$1
    shift
    setsid env -i "${fault_env[@]}" "$@" >"$db_fault/$label.server.log" 2>&1 &
    fault_pid=$!
    local ready=no
    for _ in $(seq 1 600); do
        if curl --noproxy '*' -fsS -o /dev/null "$origin/health" 2>/dev/null; then
            ready=yes
            break
        fi
        kill -0 "$fault_pid" 2>/dev/null || break
        sleep 0.1
    done
    [[ $ready == yes ]] || { cat -- "$db_fault/$label.server.log" >&2; return 1; }
    sql -c "ALTER TABLE factory_projects RENAME TO factory_projects_parity_hidden;" >/dev/null
    local status
    status=$(curl --noproxy '*' -sS -o "$db_fault/$label.body" -w '%{http_code}' -X POST \
        -H "origin: $origin" -H 'content-type: application/json' --data "$fault_body" "$origin$fault_path") || status=000
    restore_projects
    stop_fault_server
    printf '%s\n' "$status" >"$db_fault/$label.status"
}
reset_fixture
run_db_fault original npm --prefix "$lab" run dev
run_db_fault native "$fault_wrapper"
[[ $(cat -- "$db_fault/original.status") == 500 ]] &&
    jq -e '.error == "internal_error" and (.message | type == "string" and length > 0)' "$db_fault/original.body" >/dev/null ||
    { printf 'Original project-lookup fault response differed: %s\n' "$(cat -- "$db_fault/original.status")" >&2; exit 1; }
cmp -s -- "$db_fault/original.status" "$db_fault/native.status" &&
    cmp -s -- "$db_fault/original.body" "$db_fault/native.body" ||
    { printf 'Native project-lookup fault response differed from the original.\n' >&2; exit 1; }
