#!/usr/bin/env bash
# Record source-control connection and settings routes against the original server, then replay
# the same requests against native Rust with Node off PATH. Covers GET/POST connections and
# GET/POST settings, including refusals, malformed input and effects visible after each write. A
# connection POST with the projects table renamed away checks the project-lookup database error.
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
installation=b1000000-0000-4000-8000-000000000001
env_common=("PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT="$SCARLETT_PARITY_PG_PORT" PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 MASTRA_AUTO_REFRESH_PROVIDERS=false
    SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token GITLAB_ACCESS_TOKEN=scarlett-parity-synthetic-gitlab-token FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=scarlett-source-control)
wrapper=$root/run-native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab\nexec %q "$@"\n' \
    "$candidate" >"$wrapper"
chmod +x "$wrapper"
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
jq -c --arg origin "$origin" '
  .[] | (if has("body") then .body |= (if type == "string" then . else tojson end) else . end)
  | .headers = (.headers // {} | with_entries(.value |= (if . == "ORIGIN" then $origin else . end)))
' >"$root/inputs.jsonl" <<JSON
[
 {"name":"connections-get-ok","method":"GET","path":"/web/factory/projects/$project/source-control-connections","headers":{"accept":"application/json"}},
 {"name":"connections-get-missing-project","method":"GET","path":"/web/factory/projects/ffffffff-0000-4000-8000-000000000000/source-control-connections","headers":{"accept":"application/json"}},
 {"name":"connections-get-malformed-id","method":"GET","path":"/web/factory/projects/not-a-uuid/source-control-connections","headers":{"accept":"application/json"}},
 {"name":"connections-post-malformed-json","method":"POST","path":"/web/factory/projects/$project/source-control-connections","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":"{"},
 {"name":"sessions-get-ok","method":"GET","path":"/web/source-control/projects/$repository/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-missing-repository","method":"GET","path":"/web/source-control/projects/ffffffff-0000-4000-8000-000000000000/sessions","headers":{"accept":"application/json"}},
 {"name":"sessions-get-malformed-id","method":"GET","path":"/web/source-control/projects/not-a-uuid/sessions","headers":{"accept":"application/json"}},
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
total=$(wc -l <"$root/inputs.jsonl")
record_dir=$root/recording
mkdir -p "$record_dir"
reset_fixture
env -i "${env_common[@]}" "$recorder" app record "$record_dir" --name source-control-factory \
    --http --no-traps --port "$port" --inputs "$root/inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 60 --normalize uuids --normalize timestamps --json -- \
    npm --prefix "$lab" run dev >"$root/record.json"
reset_fixture
env -i "${env_common[@]}" "$recorder" app replay "$record_dir" --build "$wrapper" --json \
    >"$root/replay.json" || {
    cat -- "$root/replay.json" >&2
    exit 1
}
reset_fixture
jq -e --argjson total "$total" '.total == $total and .passed == $total and .fallback.cases == 0' \
    "$root/replay.json" >/dev/null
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
    # Boot migrations may recreate an empty factory_projects; the parked table is the real one and replaces that copy.
    sql -c "DO \$\$ BEGIN IF to_regclass('factory_projects_parity_hidden') IS NOT NULL THEN DROP TABLE IF EXISTS factory_projects; ALTER TABLE factory_projects_parity_hidden RENAME TO factory_projects; END IF; END \$\$;" >/dev/null
}
trap 'stop_fault_server; restore_projects || true' EXIT
run_db_fault() {
    local label=$1
    shift
    setsid env -i "${env_common[@]}" "$@" >"$db_fault/$label.server.log" 2>&1 &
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
# The reconcile worker ticks on boot and queries factory_projects; with the table renamed that query
# rejects unhandled in the original, racing the POST. Reconciliation is off here so only the request
# path is under test.
run_db_fault original env MASTRACODE_GITHUB_RECONCILE_ENABLED=false npm --prefix "$lab" run dev
run_db_fault native env MASTRACODE_GITHUB_RECONCILE_ENABLED=false "$wrapper"
[[ $(cat -- "$db_fault/original.status") == 500 ]] &&
    jq -e '.error == "internal_error" and (.message | type == "string" and length > 0)' "$db_fault/original.body" >/dev/null ||
    { printf 'Original project-lookup fault response differed: %s\n' "$(cat -- "$db_fault/original.status")" >&2; exit 1; }
cmp -s -- "$db_fault/original.status" "$db_fault/native.status" &&
    cmp -s -- "$db_fault/original.body" "$db_fault/native.body" ||
    { printf 'Native project-lookup fault response differed from the original.\n' >&2; exit 1; }
# Reconcile-tick fault, recorded only: the projects table is gone before boot and reconciliation stays on,
# with no request. Records each server's exit status, stderr, health and elapsed time; a divergence is
# reported to the owner before any port of a crash.
run_tick_fault() {
    local label=$1
    shift
    reset_fixture
    sql -c "ALTER TABLE factory_projects RENAME TO factory_projects_parity_hidden;" >/dev/null
    local start health=no alive=no code state
    start=$(date +%s%N)
    setsid env -i "${env_common[@]}" "$@" >"$db_fault/$label.tick.log" 2>&1 &
    fault_pid=$!
    for _ in $(seq 1 300); do
        if curl --noproxy '*' -fsS -o /dev/null "$origin/health" 2>/dev/null; then
            health=yes
            break
        fi
        state=$(ps -o stat= -p "$fault_pid" 2>/dev/null || true)
        [[ -z $state || $state == Z* ]] && break
        sleep 0.1
    done
    sleep 5
    state=$(ps -o stat= -p "$fault_pid" 2>/dev/null || true)
    if [[ -n $state && $state != Z* ]]; then
        alive=yes
        stop_fault_server
        code=killed
    else
        wait "$fault_pid" 2>/dev/null && code=0 || code=$?
        fault_pid=
    fi
    printf 'health=%s alive_after_5s=%s exit=%s elapsed_ns=%s\n' "$health" "$alive" "$code" "$(( $(date +%s%N) - start ))" \
        >"$db_fault/$label.tick.status"
    restore_projects
}
run_tick_fault original npm --prefix "$lab" run dev
run_tick_fault native "$wrapper"
reset_fixture
printf 'Source-control replay passed: %s/%s cases\n' "$total" "$total"
