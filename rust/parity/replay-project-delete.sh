#!/usr/bin/env bash
# Record the shipped local project-delete route and replay each scenario against a native candidate.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)

if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${PGPORT:-54339}/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The project delete replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the project delete replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
root=$(mktemp -d "${TMPDIR:-/tmp}/project-delete-replay.XXXXXX")
printf 'Project delete recording: %s\n' "$root"
wrapper=$root/run-native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_SOURCE_CONTROL=github SCARLETT_PARITY_COLD_PROJECT_DELETES=yes\nexec %q "$@"\n' "$candidate" >"$wrapper"
chmod +x "$wrapper"
plain=a1000000-0000-4000-8000-0000000000d1
linked=a1000000-0000-4000-8000-0000000000d2
foreign=a1000000-0000-4000-8000-0000000000d3
connection=d1000000-0000-4000-8000-0000000000d2
repository_link=e1000000-0000-4000-8000-0000000000d2
ids="'$plain','$linked','$foreign'"
server=''
stop_server() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=''
    fi
}
trap stop_server EXIT

start_server() {
    local label=$1
    shift
    PORT=4129 setsid "$@" >"$root/$label.log" 2>&1 &
    server=$!
    for ((attempt=0; attempt<100; attempt++)); do
        if curl -fsS --max-time 1 http://127.0.0.1:4129/health >/dev/null 2>&1; then return; fi
        kill -0 "$server" || break
        sleep .2
    done
    cat -- "$root/$label.log" >&2
    return 1
}

sql() {
    psql "$DATABASE_URL" -XAtq -F $'\t' -v ON_ERROR_STOP=1 "$@"
}

# Every original/candidate scenario starts from the same fixed fixture, including mutations.
reset_fixture() {
    bash "$source_dir/project-delete-reset.sh" "$1"
}

dump_state() {
    sql >"$1" <<SQL
SELECT 'project', to_jsonb(t) FROM factory_projects t WHERE id::text IN ($ids) ORDER BY id;
SELECT 'connection', to_jsonb(t) FROM factory_project_source_control_connections t
  WHERE factory_project_id::text IN ($ids) ORDER BY id;
SELECT 'repository_link', to_jsonb(t) FROM factory_project_repositories t
  WHERE connection_id = '$connection' ORDER BY id;
SELECT 'repository', to_jsonb(t) FROM source_control_repositories t WHERE external_id = '5902';
SELECT 'subscription', to_jsonb(t) FROM intake_source_subscriptions t
  WHERE factory_project_id::text IN ($ids) ORDER BY id;
SELECT 'session', to_jsonb(t) FROM source_control_sessions t WHERE project_repository_id = '$repository_link' ORDER BY id;
SELECT 'session_repository', to_jsonb(t) FROM source_control_session_repositories t
  WHERE project_repository_id = '$repository_link' ORDER BY id;
SELECT 'board', jsonb_build_object('id', t.id, 'org_id', t.org_id, 'revision', t.revision, 'sessions', t.sessions)
  FROM factory_board_items t WHERE t.id::text IN ('f6000000-0000-4000-8000-0000000000d2', 'f6000000-0000-4000-8000-0000000000d3')
  ORDER BY t.id;
SQL
}

assert_state() {
    local case_name=$1
    local state_file=$2
    local project_count plain_project_count connection_count link_count linked_binding_count plain_binding_count
    local session_count local_ref_count kept_ref_count foreign_ref_count
    project_count=$(sql -c "SELECT count(*) FROM factory_projects WHERE id='$linked'")
    plain_project_count=$(sql -c "SELECT count(*) FROM factory_projects WHERE id='$plain'")
    connection_count=$(sql -c "SELECT count(*) FROM factory_project_source_control_connections WHERE id='$connection'")
    link_count=$(sql -c "SELECT count(*) FROM factory_project_repositories WHERE id='$repository_link'")
    linked_binding_count=$(sql -c "SELECT count(*) FROM intake_source_subscriptions WHERE factory_project_id='$linked'")
    plain_binding_count=$(sql -c "SELECT count(*) FROM intake_source_subscriptions WHERE factory_project_id='$plain'")
    session_count=$(sql -c "SELECT count(*) FROM source_control_sessions WHERE project_repository_id='$repository_link'")
    local_ref_count=$(sql -c "SELECT count(*) FROM factory_board_items b, jsonb_each(b.sessions) e WHERE e.value->>'sessionId'='fixture-delete-session-local'")
    kept_ref_count=$(sql -c "SELECT count(*) FROM factory_board_items b, jsonb_each(b.sessions) e WHERE e.value->>'sessionId'='fixture-delete-session-kept'")
    foreign_ref_count=$(sql -c "SELECT count(*) FROM factory_board_items b, jsonb_each(b.sessions) e WHERE e.value->>'sessionId'='fixture-delete-session-foreign'")
    case $case_name in
        refusals)
            [[ $project_count == 1 && $plain_project_count == 1 && $connection_count == 1 && $link_count == 1 &&
                $linked_binding_count == 1 && $plain_binding_count == 1 ]]
            ;;
        linked)
            [[ $project_count == 0 && $plain_project_count == 1 && $connection_count == 0 && $link_count == 0 &&
                $linked_binding_count == 0 && $plain_binding_count == 1 ]]
            ;;
        plain)
            [[ $project_count == 1 && $plain_project_count == 0 && $connection_count == 1 && $link_count == 1 &&
                $linked_binding_count == 1 && $plain_binding_count == 0 ]]
            ;;
        late-failure)
            [[ $project_count == 1 && $plain_project_count == 1 && $connection_count == 0 && $link_count == 0 &&
                $linked_binding_count == 1 && $plain_binding_count == 1 ]]
            ;;
        with-sessions)
            [[ $project_count == 0 && $plain_project_count == 1 && $connection_count == 0 && $link_count == 0 &&
                $linked_binding_count == 0 && $plain_binding_count == 1 && $session_count == 0 &&
                $local_ref_count == 0 && $kept_ref_count == 1 && $foreign_ref_count == 1 ]]
            ;;
        with-sessions-late-failure)
            [[ $project_count == 1 && $plain_project_count == 1 && $connection_count == 0 && $link_count == 0 &&
                $linked_binding_count == 1 && $plain_binding_count == 1 && $session_count == 0 &&
                $local_ref_count == 0 && $kept_ref_count == 1 && $foreign_ref_count == 1 ]]
            ;;
        *) printf 'Unknown project-delete assertion: %s\n' "$case_name" >&2; return 2 ;;
    esac
    [[ -s $state_file ]]
}

assert_recorded_response() {
    local name=$1 status=$2 http_dir=$3
    local toml=$http_dir/$name.toml body expected
    if [[ ! -f $toml ]]; then
        toml=$(find "$http_dir" -maxdepth 1 -type f -name "*-$name.toml" -print -quit)
    fi
    body=${toml%.toml}.body
    [[ -f $toml ]] && grep -Fqx "status = $status" "$toml" || {
        printf 'Missing exact HTTP status %s for %s\n' "$status" "$name" >&2
        return 1
    }
    case $status in
        204) expected='' ;;
        404) expected='{"error":"Project not found"}' ;;
        500) expected='{"error":"internal_error","message":"Scarlett replay rejected project deletion"}' ;;
    esac
    if [[ -f $body ]]; then
        if [[ $(<"$body") == "$expected" ]]; then return; fi
        printf 'Unexpected %s body for %s: ' "$status" "$name" >&2
        cat -- "$body" >&2
        return 1
    fi
    [[ $status == 204 ]]
}

run_scenario() {
    local scenario=$1 assertion=$2
    shift 2
    local case_root=$root/$scenario input=$root/$scenario.jsonl name
    mkdir -p "$case_root/recording"
    : >"$input"
    for name in "$@"; do
        jq -c --arg name "$name" 'select(.name == $name)' "$source_dir/project-delete-inputs.jsonl" >>"$input"
    done
    [[ -s $input ]] || { printf 'No inputs selected for %s\n' "$scenario" >&2; return 2; }

    reset_fixture "$assertion"
    dump_state "$case_root/before.tsv"
    "$recorder" app record "$case_root/recording" --name "$scenario" --http --no-traps \
        --inputs "$input" --db-reset "bash $source_dir/project-delete-reset.sh $assertion" \
        --ready 'GET /health' --ready-timeout 30 -- \
        env -u GITLAB_ACCESS_TOKEN GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token \
        HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
    for name in "$@"; do
        case $name in
            *-204) assert_recorded_response "$name" 204 "$case_root/recording/rust/app-cases/http" ;;
            *-500) assert_recorded_response "$name" 500 "$case_root/recording/rust/app-cases/http" ;;
            *) assert_recorded_response "$name" 404 "$case_root/recording/rust/app-cases/http" ;;
        esac
    done
    dump_state "$case_root/original.tsv"
    if [[ $assertion == refusals ]]; then
        diff -u "$case_root/before.tsv" "$case_root/original.tsv"
    fi
    assert_state "$assertion" "$case_root/original.tsv"

    reset_fixture "$assertion"
    local report=$case_root/candidate-replay.json expected
    "$recorder" app replay "$case_root/recording" --build "$wrapper" --json >"$report" || {
        cat -- "$report"
        return 1
    }
    expected=$(wc -l <"$input")
    jq -e --argjson n "$expected" '.passed == $n and .total == $n and (.fallback.names // []) == []' "$report" >/dev/null || {
        cat -- "$report"
        return 1
    }
    dump_state "$case_root/candidate.tsv"
    assert_state "$assertion" "$case_root/candidate.tsv"
    diff -u "$case_root/original.tsv" "$case_root/candidate.tsv"
}

# Sessions of the linked project are retired natively before its connection is removed; the
# with-sessions scenarios below cover that path, including a late project failure after it.
run_scenario refusals refusals project-delete-invalid-id project-delete-missing-id project-delete-foreign-owner

# A recorder probes each input twice for noise. A successful delete can only
# happen once per fixture, so compare the stateful sequence directly instead.
project_http() {
    local method=$1 project=$2 expected_status=$3 expected_body=$4 output=$5 status
    status=$(curl --silent --show-error --max-time 10 --output "$output" --write-out '%{http_code}' \
        -X "$method" -H 'Accept: application/json' "http://127.0.0.1:4129/web/factory/projects/$project")
    if [[ $status != "$expected_status" || $(<"$output") != "$expected_body" ]]; then
        printf 'Unexpected %s %s response: %s %s\n' "$method" "$project" "$status" "$(<"$output")" >&2
        return 1
    fi
}

run_success_sequence() {
    local label=$1
    shift
    reset_fixture linked
    start_server "$label" "$@"
    project_http DELETE "$linked" 204 '' "$root/$label.linked.body"
    dump_state "$root/$label.linked.tsv"
    assert_state linked "$root/$label.linked.tsv"
    project_http DELETE "$linked" 404 '{"error":"Project not found"}' "$root/$label.repeat.body"
    project_http GET "$linked" 404 '{"error":"Project not found"}' "$root/$label.after-delete.body"
    dump_state "$root/$label.repeat.tsv"
    diff -u "$root/$label.linked.tsv" "$root/$label.repeat.tsv"
    reset_fixture plain
    project_http DELETE "$plain" 204 '' "$root/$label.plain.body"
    dump_state "$root/$label.plain.tsv"
    assert_state plain "$root/$label.plain.tsv"
    stop_server
}

run_success_sequence original env -u GITLAB_ACCESS_TOKEN \
    GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
run_success_sequence native "$wrapper"
for scenario in linked repeat plain; do
    diff -u "$root/original.$scenario.body" "$root/native.$scenario.body"
    diff -u "$root/original.$scenario.tsv" "$root/native.$scenario.tsv"
done
run_scenario late-failure late-failure project-delete-late-failure-500
run_scenario with-sessions with-sessions project-delete-with-sessions-204
run_scenario with-sessions-late-failure with-sessions-late-failure project-delete-with-sessions-late-failure-500
sql -c 'DROP TRIGGER scarlett_delete_replay ON factory_projects; DROP FUNCTION scarlett_delete_replay_failure()' >/dev/null
printf 'PASS: exact project deletion replay and PostgreSQL effects, including late project rollback after link cleanup.\n'
