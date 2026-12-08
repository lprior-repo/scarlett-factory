#!/usr/bin/env bash
# Replay Factory environment PATCH refusals and compare stateful PATCH/GET effects.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)

if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The environment PATCH replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the environment PATCH replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
root=$(mktemp -d "$lab/environment-patch-replay.XXXXXX")
printf 'Environment PATCH recording: %s\n' "$root"
wrapper=$root/run-native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab\nexec %q "$@"\n' \
    "$candidate" >"$wrapper"
chmod +x "$wrapper"
project=a1000000-0000-4000-8000-000000000001
other=a1000000-0000-4000-8000-000000000002
ids="'$project','$other'"
server=''
stop_server() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=''
    fi
}
gitlab_url=http://127.0.0.1:4131
node --input-type=module - <<'JS' >"$root/gitlab-provider.log" 2>&1 &
import { createServer } from "node:http";
createServer((request, response) => {
  response.setHeader("content-type", "application/json");
  if (request.method === "GET" && request.url === "/api/v4/user") {
    response.end('{"id":1,"username":"parity","name":"Parity"}');
  } else if (request.method === "GET" && request.url.split("?")[0] === "/api/v4/projects") {
    response.end("[]");
  } else {
    response.statusCode = 404;
    response.end('{"message":"Not Found"}');
  }
}).listen(4131, "127.0.0.1");
JS
gitlab_fixture=$!
trap 'stop_server; kill "$gitlab_fixture" 2>/dev/null || true; wait "$gitlab_fixture" 2>/dev/null || true' EXIT
for ((attempt=0; attempt<50; attempt++)); do
    if curl -fsS --max-time 1 "$gitlab_url/api/v4/user" >/dev/null 2>&1; then break; fi
    kill -0 "$gitlab_fixture" || break
    sleep .1
done
curl -fsS --max-time 1 "$gitlab_url/api/v4/user" >/dev/null
original_cmd=(env GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token
    GITLAB_ACCESS_TOKEN=scarlett-parity-synthetic-gitlab-token GITLAB_BASE_URL="$gitlab_url"
    HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev)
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
sql() { psql "$DATABASE_URL" -XAtq -F $'\t' -v ON_ERROR_STOP=1 "$@"; }
reset_fixture() {
    sql -c 'DROP TRIGGER IF EXISTS scarlett_environment_patch_failure ON factory_projects; DROP FUNCTION IF EXISTS scarlett_environment_patch_fail()' >/dev/null
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/project-storage-fixtures.sql"
    if [[ ${1:-} == failure ]]; then
        sql <<SQL
CREATE FUNCTION scarlett_environment_patch_fail() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN
    IF NEW.id = '$project'::uuid AND NEW.workspace_setup_command = 'must rollback' THEN
        RAISE EXCEPTION 'Scarlett environment replay rejected project update';
    END IF;
    RETURN NEW;
END;
\$\$;
CREATE TRIGGER scarlett_environment_patch_failure BEFORE UPDATE ON factory_projects
    FOR EACH ROW EXECUTE FUNCTION scarlett_environment_patch_fail();
SQL
    fi
}
state() {
    sql >"$1" <<SQL
SELECT 'project', (to_jsonb(t) - 'updated_at') FROM factory_projects t WHERE id::text IN ($ids) ORDER BY id;
SELECT 'connection', to_jsonb(t) FROM factory_project_source_control_connections t WHERE factory_project_id::text IN ($ids) ORDER BY id;
SELECT 'repository_link', (to_jsonb(t) - 'updated_at') FROM factory_project_repositories t
  WHERE connection_id IN (SELECT id::text FROM factory_project_source_control_connections WHERE factory_project_id::text IN ($ids)) ORDER BY id;
SELECT 'unrelated_project', (to_jsonb(t) - 'updated_at') FROM factory_projects t WHERE id::text NOT IN ($ids) ORDER BY id;
SELECT 'unrelated_connection', (to_jsonb(t) - 'created_at') FROM factory_project_source_control_connections t
  WHERE factory_project_id::text NOT IN ($ids) ORDER BY id;
SELECT 'unrelated_repository_link', (to_jsonb(t) - 'updated_at') FROM factory_project_repositories t
  WHERE connection_id NOT IN (SELECT id::text FROM factory_project_source_control_connections WHERE factory_project_id::text IN ($ids)) ORDER BY id;
SQL
}
timestamps() {
    sql >"$1" <<SQL
SELECT 'project', id, updated_at FROM factory_projects WHERE id::text IN ($ids) ORDER BY id;
SELECT 'repository_link', pr.id, pr.updated_at FROM factory_project_repositories pr
  WHERE connection_id IN (SELECT id::text FROM factory_project_source_control_connections WHERE factory_project_id::text IN ($ids)) ORDER BY pr.id;
SQL
}
request() {
    local method=$1 id=$2 body=$3 output=$4 status
    status=$(curl --silent --show-error --max-time 15 --output "$output" --write-out '%{http_code}' \
        -X "$method" -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data-binary "$body" "http://127.0.0.1:4129/web/factory/projects/$id/environment")
    printf '%s\n' "$status" >"$output.status"
}
get_environment() {
    local id=$1 output=$2 status
    status=$(curl --silent --show-error --max-time 15 --output "$output" --write-out '%{http_code}' \
        -H 'Accept: application/json' "http://127.0.0.1:4129/web/factory/projects/$id/environment")
    printf '%s\n' "$status" >"$output.status"
}
compare_response() {
    local left=$1 right=$2
    [[ $(<"$left.status") == $(<"$right.status") ]]
    if jq -e . "$left" >/dev/null 2>&1 && jq -e . "$right" >/dev/null 2>&1; then
        diff -u <(jq -S . "$left") <(jq -S . "$right")
    else
        cmp -- "$left" "$right"
    fi
}
run_refusals() {
    local stage=$1 recording=$root/refusals name http_dir=$root/refusals/rust/app-cases/http
    reset_fixture
    state "$root/$stage.refusal-before.tsv"
    if [[ $stage == original ]]; then
        mkdir -p "$recording"
        cat "$source_dir/environment-inputs.jsonl" "$source_dir/environment-patch-inputs.jsonl" >"$root/http-inputs.jsonl"
        "$recorder" app record "$recording" --name environment-http --http --no-traps \
            --inputs "$root/http-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- \
            "${original_cmd[@]}"
        for name in missing-project-before-invalid-schema malformed-project-before-invalid-schema foreign-project-before-invalid-schema uppercase-repository; do
            grep -Fqx 'status = 404' "$http_dir/$name.toml"
        done
        # These response details are oracle data from the shipped original. Keep the exact files in
        # the recording; Main's verification pins any diagnostics whose issue wording is versioned.
    else
        "$recorder" app replay "$recording" --build "$wrapper" --json >"$root/refusals.native.json" || {
            cat -- "$root/refusals.native.json"; return 1;
        }
        jq -e '.passed == 15 and .total == 15 and .fallback.names == []' "$root/refusals.native.json" >/dev/null
    fi
    state "$root/$stage.refusal-after.tsv"
    diff -u "$root/$stage.refusal-before.tsv" "$root/$stage.refusal-after.tsv"
}

# Scoped project existence precedes schema parsing; all other refusals are captured from the shipped
# original and replayed byte-for-byte by Rust Anything. Avoid guessing version-dependent issue text.
run_refusals original
run_refusals native

# Direct requests are deliberately stateful: record each PATCH and its following GET once, then
# compare the original and native responses and durable effects. Updated timestamps are excluded
# from cross-run equality; direct assertions below establish that successful writes advance them.
run_sequence() {
    local label=$1 mode=$2
    local output_dir=$root/$label
    reset_fixture
    mkdir -p "$output_dir"
    state "$output_dir/before.tsv"
    local project_updated_before link_updated_before
    project_updated_before=$(sql -c "SELECT updated_at FROM factory_projects WHERE id='$project'")
    link_updated_before=$(sql -c "SELECT updated_at FROM factory_project_repositories WHERE id='e1000000-0000-4000-8000-000000000001'")
    if [[ $mode == original ]]; then
        start_server "$label" "${original_cmd[@]}"
    else
        start_server "$label" "$wrapper"
    fi
    local n=0 body
    step() {
        n=$((n + 1))
        body=$1
        request PATCH "$project" "$body" "$output_dir/$n.patch"
        get_environment "$project" "$output_dir/$n.get"
        [[ $(<"$output_dir/$n.patch.status") == 200 && $(<"$output_dir/$n.get.status") == 200 ]] || {
            printf 'Unexpected PATCH/GET status at stateful step %s: %s / %s\n' "$n" \
                "$(<"$output_dir/$n.patch.status")" "$(<"$output_dir/$n.get.status")" >&2
            return 1
        }
        compare_response "$output_dir/$n.patch" "$output_dir/$n.get"
    }
    step '{"workspaceSetupCommand":"  make setup  ","sandboxWorkingDirectory":"  /workspace/new  "}'
    step '{"workspaceSetupCommand":null,"sandboxWorkingDirectory":null}'
    # An empty list is a valid no-op; the next complete reorder updates inclusion and commands.
    step '{"repositories":[]}'
    jq -e '.environment.workspaceSetupCommand == "make setup" and .environment.sandboxWorkingDirectory == "/workspace/new"' "$output_dir/1.get" >/dev/null
    jq -e '.environment.workspaceSetupCommand == null and .environment.sandboxWorkingDirectory == null' "$output_dir/2.get" >/dev/null
    jq -e '.environment.repositories | length == 6' "$output_dir/3.get" >/dev/null
    step '{"repositories":[{"projectRepositoryId":"e1000000-0000-4000-8000-000000000002","position":2,"inEnvironment":false,"setupCommand":"  echo second  ","teardownCommand":" echo done "},{"projectRepositoryId":"e1000000-0000-4000-8000-000000000001","position":1,"inEnvironment":true,"setupCommand":"  echo first  ","teardownCommand":null},{"projectRepositoryId":"e1000000-0000-4000-8000-000000000003","position":3},{"projectRepositoryId":"e1000000-0000-4000-8000-000000000004","position":4},{"projectRepositoryId":"e1000000-0000-4000-8000-000000000005","position":5},{"projectRepositoryId":"e1000000-0000-4000-8000-000000000006","position":6}]}'
    # Supplying a settings patch prunes a stored key left by an old provider.
    sql -c "UPDATE factory_projects SET sandbox_settings='{\"retiredSetting\":true}'::jsonb WHERE id='$project'" >/dev/null
    request PATCH "$project" '{"settings":{"unknown":true},"workspaceSetupCommand":"must not save"}' \
        "$output_dir/stale-rejection"
    [[ $(<"$output_dir/stale-rejection.status") == 400 ]]
    jq -e '.error == "invalid_environment" and (.issues | length == 2)' "$output_dir/stale-rejection" >/dev/null
    [[ $(sql -c "SELECT sandbox_settings FROM factory_projects WHERE id='$project'") == '{"retiredSetting": true}' ]]
    [[ $(sql -c "SELECT workspace_setup_command IS NULL FROM factory_projects WHERE id='$project'") == t ]]
    step '{"settings":{},"workspaceSetupCommand":"printf ready"}'
    state "$output_dir/after.tsv"
    [[ $(sql -c "SELECT count(*) FROM factory_project_repositories pr JOIN factory_project_source_control_connections c ON c.id::text=pr.connection_id WHERE c.factory_project_id='$project'") == 6 ]]
    [[ $(sql -c "SELECT position || ':' || in_environment || ':' || COALESCE(setup_command,'<null>') || ':' || COALESCE(teardown_command,'<null>') FROM factory_project_repositories WHERE id='e1000000-0000-4000-8000-000000000002'") == '2:false:echo second:echo done' ]]
    jq -e '.environment.settings == {} and .environment.workspaceSetupCommand == "printf ready" and .environment.sandboxWorkingDirectory == null' "$output_dir/5.get" >/dev/null

    # Check the PATCH response and stored value before a GET can normalize settings.
    sql -c "UPDATE factory_projects SET sandbox_settings='{\"retiredSetting\":true}'::jsonb WHERE id='$project'" >/dev/null
    request PATCH "$project" '{"workspaceSetupCommand":"  printf workspace  "}' "$output_dir/workspace-only"
    [[ $(<"$output_dir/workspace-only.status") == 200 ]]
    jq -e '.environment.workspaceSetupCommand == "printf workspace"' "$output_dir/workspace-only" >/dev/null
    state "$output_dir/workspace-only.tsv"
    local project_updated_after link_updated_after
    project_updated_after=$(sql -c "SELECT updated_at FROM factory_projects WHERE id='$project'")
    link_updated_after=$(sql -c "SELECT updated_at FROM factory_project_repositories WHERE id='e1000000-0000-4000-8000-000000000001'")
    [[ $project_updated_after > $project_updated_before && $link_updated_after > $link_updated_before ]]
    stop_server
}
run_sequence original original
run_sequence native native
for n in 1 2 3 4 5; do
    compare_response "$root/original/$n.patch" "$root/native/$n.patch"
    compare_response "$root/original/$n.get" "$root/native/$n.get"
done
diff -u "$root/original/after.tsv" "$root/native/after.tsv"
compare_response "$root/original/stale-rejection" "$root/native/stale-rejection"
compare_response "$root/original/workspace-only" "$root/native/workspace-only"
diff -u "$root/original/workspace-only.tsv" "$root/native/workspace-only.tsv"

# A late failure after changing the link must roll back both the link and the project.
run_failure() {
    local label=$1 mode=$2
    local output_dir=$root/$label
    reset_fixture failure
    timestamps "$output_dir.before-times.tsv"
    state "$output_dir.before.tsv"
    if [[ $mode == original ]]; then
        start_server "$label" "${original_cmd[@]}"
    else
        start_server "$label" "$wrapper"
    fi
    request PATCH "$project" '{"workspaceSetupCommand":"must rollback","repositories":[{"projectRepositoryId":"e1000000-0000-4000-8000-000000000001","inEnvironment":false}]}' "$output_dir.patch"
    [[ $(<"$output_dir.patch.status") == 500 ]]
    jq -e '. == {"error":"internal_error","message":"Scarlett environment replay rejected project update"}' "$output_dir.patch" >/dev/null
    state "$output_dir.after.tsv"
    timestamps "$output_dir.after-times.tsv"
    diff -u "$output_dir.before-times.tsv" "$output_dir.after-times.tsv"
    stop_server
    diff -u "$output_dir.before.tsv" "$output_dir.after.tsv"
}
mkdir -p "$root/failure-original" "$root/failure-native"
run_failure failure-original original
run_failure failure-native native
compare_response "$root/failure-original.patch" "$root/failure-native.patch"
sql -c 'DROP TRIGGER scarlett_environment_patch_failure ON factory_projects; DROP FUNCTION scarlett_environment_patch_fail()' >/dev/null
# Stored settings are read back unchanged: the local schema declares no properties, so GET never
# prunes a rejected key. Each shape is compared with the shipped original on the same database rows.
stored_values=('{"retiredSetting":true}' '{"retiredSetting":true,"nested":{"items":[1,"two"]}}' '["kept"]' '"legacy text"')
run_stored_get() {
    local label=$1 mode=$2 output_dir index value
    output_dir=$root/stored-$label
    reset_fixture
    mkdir -p "$output_dir"
    if [[ $mode == original ]]; then
        start_server "stored-$label" "${original_cmd[@]}"
    else
        start_server "stored-$label" "$wrapper"
    fi
    index=0
    for value in "${stored_values[@]}"; do
        index=$((index + 1))
        sql -c "UPDATE factory_projects SET sandbox_settings='$value'::jsonb WHERE id='$project'" >/dev/null
        timestamps "$output_dir/$index.before-times.tsv"
        get_environment "$project" "$output_dir/$index.get"
        [[ $(<"$output_dir/$index.get.status") == 200 ]]
        jq -e --argjson expected "$value" '.environment.settings == $expected' "$output_dir/$index.get" >/dev/null
        timestamps "$output_dir/$index.after-times.tsv"
        diff -u "$output_dir/$index.before-times.tsv" "$output_dir/$index.after-times.tsv"
    done
    stop_server
}
run_stored_get original original
run_stored_get native native
for ((index = 1; index <= ${#stored_values[@]}; index++)); do
    compare_response "$root/stored-original/$index.get" "$root/stored-native/$index.get"
done
printf 'PASS: environment PATCH refusals, stateful PATCH/GET effects, and rollback matched the shipped original.\n'
