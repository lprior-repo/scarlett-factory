#!/usr/bin/env bash
# Compare Factory session-repository responses against the shipped original in the isolated parity lab.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)

if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'Use the disposable Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the session repository replay with only loopback networking.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/session-repository-fixtures.sh"; session_repository_fixtures_sql)

replay=$(mktemp -d "${TMPDIR:-/tmp}/session-repository-replay.XXXXXX")
project=a1000000-0000-4000-8000-000000000031
unlinked_project=a1000000-0000-4000-8000-000000000032
no_environment_project=a1000000-0000-4000-8000-000000000033
card=72300000-0000-4000-8000-0000000000
link=e1300000-0000-4000-8000-0000000000
resolved() { printf '{"status":"resolved","projectRepositoryId":"%s%s","slug":"%s"}' "$link" "$1" "$2"; }
unlinked() { printf '{"status":"unlinked","hint":"%s"}' "$1"; }

record_profile() {
    local profile=$1 source_control=$2
    local recording=$replay/$profile input=$replay/$profile.jsonl
    local expected=$replay/$profile.tsv name project_id card_id status body query cases=0
    local original_env=(env -u GITHUB_ACCESS_TOKEN -u GITLAB_ACCESS_TOKEN HOST=127.0.0.1 HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false MASTRA_TELEMETRY_DISABLED=1 npm_config_update_notifier=false)
    case $source_control in
        github) original_env+=(GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token) ;;
        gitlab) original_env+=(GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token GITLAB_ACCESS_TOKEN=scarlett-parity-synthetic-gitlab-token GITLAB_BASE_URL="$gitlab_url") ;;
    esac
    : >"$input"
    : >"$expected"
    while IFS=$'\t' read -r name project_id card_id status body query; do
        [[ -n $name ]] || continue
        jq -cn --arg name "$name" \
            --arg path "/web/factory/projects/$project_id/work-items/$card_id/session-repository$query" \
            '{name:$name, method:"GET", path:$path, headers:{accept:"application/json"}}' >>"$input"
        printf '%s\t%s\t%s\n' "$name" "$status" "$body" >>"$expected"
        cases=$((cases + 1))
    done
    mkdir "$recording"
    printf 'Session repository replay (%s): %s\n' "$profile" "$recording"
    "$recorder" app record "$recording" --name "session-repository-$profile" --http --no-traps \
        --inputs "$input" --ready 'GET /health' --ready-timeout 30 --port 4127 -- \
        "${original_env[@]}" npm --prefix "$lab" run dev
    local http=$recording/rust/app-cases/http
    while IFS=$'\t' read -r name status body; do
        if ! grep -Fxq "status = $status" "$http/$name.toml" || [[ $(<"$http/$name.body") != "$body" ]]; then
            printf 'Unexpected original response for %s (wanted %s %s)\n' "$name" "$status" "$body" >&2
            grep '^status' "$http/$name.toml" >&2
            cat -- "$http/$name.body" >&2
            return 1
        fi
    done <"$expected"
    local wrapper=$recording/run-native-only
    {
        printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\n'
        if [[ -n $source_control ]]; then
            printf 'export SCARLETT_PARITY_SOURCE_CONTROL=%q\n' "$source_control"
        else
            printf 'unset SCARLETT_PARITY_SOURCE_CONTROL\n'
        fi
        printf 'exec %q "$@"\n' "$candidate"
    } >"$wrapper"
    chmod +x "$wrapper"
    "$recorder" app replay "$recording" --build "$wrapper" --json >"$recording/replay.json" || {
        jq . "$recording/replay.json" >&2
        return 1
    }
    jq -e --argjson cases "$cases" '.passed == $cases and .total == $cases and .fallback.names == []' "$recording/replay.json"
}

project_404='{"error":"Project not found"}'
card_404='{"error":"Work item not found"}'
record_profile no-provider-tokens '' <<CASES
github-card-without-provider-token	$project	${card}01	503	{"error":"factory_session_repository_unavailable"}
CASES
record_profile github github <<CASES
missing-project	00000000-0000-4000-8000-000000000001	${card}01	404	$project_404
card-in-another-project	$project	${card}10	404	$card_404
malformed-project	not-a-uuid	${card}01	404	$project_404
malformed-card	$project	not-a-uuid	404	$card_404
missing-card	$project	${card}99	404	$card_404
portable-work-item-id	$project	71300000-0000-4000-8000-000000000001	404	$card_404
project-with-no-link	$unlinked_project	${card}10	200	$(unlinked 'Factory project has no linked source-control repository.')
external-origin-id-wins	$project	${card}01	200	$(resolved 01 parity/alpha)
origin-slug-overrides-board-slug	$project	${card}02	200	$(resolved 01 parity/alpha)
stale-external-id-url-hint	$project	${card}03	200	$(unlinked 'Repository parity/stale is not linked to this Factory.')
other-provider-hint	$project	${card}04	200	$(unlinked 'This card comes from GitLab, and no GitLab repository is linked to this Factory.')
unnamed-card-uses-first-environment-repository	$project	${card}05	200	$(resolved 01 parity/alpha)
duplicate-slug-prefers-environment-link	$project	${card}06	200	$(resolved 04 parity/shared)
linear-project-map	$project	${card}07	200	$(resolved 02 parity/beta)
explicit-slug-wins-over-linear-map	$project	${card}08	200	$(resolved 01 parity/alpha)
session-id-query-ignored	$project	${card}01	200	$(resolved 01 parity/alpha)	?sessionId=must-not-change-resolution
unnamed-card-no-environment-repositories	$no_environment_project	${card}11	200	$(unlinked 'None of the repositories linked to this Factory is in its environment.')
CASES
# The shipped GitLab integration probes its configured host during startup.
# Serve only disposable provider discovery responses; repository selection uses PostgreSQL.
gitlab_url=http://127.0.0.1:4131
node --input-type=module - <<'JS' >"$replay/gitlab-provider.log" 2>&1 &
import { createServer } from "node:http";
createServer((request, response) => {
  const path = request.url.split("?")[0];
  response.setHeader("content-type", "application/json");
  if (request.method === "GET" && path === "/api/v4/user") {
    response.end('{"id":1,"username":"parity","name":"Parity"}');
  } else if (request.method === "GET" && (path === "/api/v4/projects" ||
           /^\/api\/v4\/projects\/9101\/(?:issues|merge_requests)$/.test(path))) {
    response.end("[]");
  } else {
    response.statusCode = 404;
    response.end('{"message":"Not Found"}');
  }
}).listen(4131, "127.0.0.1");
JS
gitlab_fixture=$!
trap 'kill "$gitlab_fixture" 2>/dev/null || true; wait "$gitlab_fixture" 2>/dev/null || true' EXIT
for ((attempt=0; attempt<50; attempt++)); do
    if curl -fsS --max-time 1 "$gitlab_url/api/v4/user" >/dev/null 2>&1; then break; fi
    kill -0 "$gitlab_fixture" || break
    sleep .1
done
curl -fsS --max-time 1 "$gitlab_url/api/v4/user" >/dev/null
record_profile gitlab gitlab <<CASES
gitlab-external-origin-id	$unlinked_project	${card}10	200	$(resolved 08 parity/gitlab)
default-github-partition-in-gitlab-profile	$no_environment_project	${card}11	200	$(unlinked 'None of the repositories linked to this Factory is in its environment.')
multiple-source-control-providers	$project	${card}04	500	{"error":"internal_error","message":"Factory project has repositories linked through multiple source-control providers."}
CASES
printf 'PASS: exact original and native session repository responses, with no fallback.\n'
