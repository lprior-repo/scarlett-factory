#!/usr/bin/env bash
# Record `POST /web/source-control/projects/{id}/sessions` against the original server, then replay the
# same requests against native Rust with Node off PATH. Covers create success (generated and requested
# ids, private and org visibility, explicit branch and base), idempotent re-create, id conflicts across
# branches, every validation refusal, oversize and malformed bodies, auth refusals and the remote-host
# refusal. A second pass with only GitHub configured proves GitLab repositories are refused.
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
# The storage and session fixtures TRUNCATE and reload their tables, so rows created by POST cases
# are dropped before the original recording and again before the native replay.
reset_fixture() {
    psql_fixture project-storage-fixtures.sql
    psql_fixture source-control-sessions-fixtures.sql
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
# A 4 MiB title (a body over 4 MiB, which the original accepts with 200) is generated rather than
# checked in; the title is normalised server-side, so the recorded response stays small.
head -c 4718592 /dev/zero | tr '\0' a >"$root/big-title.txt"
jq -nc --arg origin "$origin" --arg path "/web/source-control/projects/$repository/sessions" --rawfile title "$root/big-title.txt" '
  {name: "create-body-over-4mib-accepted", method: "POST", path: $path,
   headers: {origin: $origin, "content-type": "application/json"},
   body: ("{\"title\":\"" + $title + "\"}")}' >>"$root/inputs-both.jsonl"
# GitHub-only: GITLAB_ACCESS_TOKEN unset, so the GitLab repository must be refused.
normalize_inputs >"$root/inputs-github.jsonl" <<JSON
[
 {"name":"create-gitlab-repository-github-only","method":"POST","path":"/web/source-control/projects/$gitlab_repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"title":"refused"}},
 {"name":"create-github-repository-github-only","method":"POST","path":"/web/source-control/projects/$repository/sessions","headers":{"origin":"ORIGIN","content-type":"application/json"},"body":{"title":"github"}}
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
    env -i "${env_common[@]}" "${env_pass[@]}" "$recorder" app record "$record_dir" --name source-control-session-create \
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
    printf 'Source-control session-create replay (%s) passed: %s/%s cases\n' "$name" "$total" "$total"
}
run_pass both github,gitlab "$root/inputs-both.jsonl"
run_pass github-only github "$root/inputs-github.jsonl"
