#!/usr/bin/env bash
# Run inside the disposable lab. Records the original Platform connect-tools answer for no credentials,
# a secret key without a project id, and one configured Factory per Platform fixture mode (loopback
# Platform stub on 44207, selected by the x-mastra-project-id header). Each configured recording replays
# natively: the zero-connection mode is answered by the native path; error, listed, and catalog-failure
# modes are checked for an identical answer whichever path serves them.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the platform connect-tools replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
for port in 4207 44207; do
    if ss -Hln "sport = :$port" | grep -q .; then
        printf 'Refusing: TCP port %s is already occupied.\n' "$port" >&2
        exit 2
    fi
done

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/platform-connect-tools-replay.XXXXXX")
printf 'Platform connect-tools replay: %s\n' "$recording"
inputs=$source_dir/platform-connect-tools-inputs.jsonl
configured_inputs=$source_dir/platform-connect-tools-configured-inputs.jsonl
count=$(wc -l < "$inputs")
configured_count=$(wc -l < "$configured_inputs")
platform_stub_url=http://127.0.0.1:44207
stub_token=synthetic-platform-token

rustc --edition=2024 "$source_dir/platform-connect-fixture.rs" -o "$recording/platform-connect-fixture"
stub_log=$recording/platform-connect-fixture.jsonl
: >"$stub_log"
env -i PATH="$PATH" "$recording/platform-connect-fixture" "$stub_log" \
    >"$recording/stub.stdout" 2>"$recording/stub.stderr" &
stub_pid=$!
stop_stub() {
    if [[ -n ${stub_pid:-} ]]; then
        kill -TERM "$stub_pid" 2>/dev/null || true
        wait "$stub_pid" 2>/dev/null || true
        stub_pid=
    fi
}
trap stop_stub EXIT
for ((attempt = 0; attempt < 100; attempt++)); do
    if curl --noproxy '*' -fsS --max-time 1 "$platform_stub_url/health" >/dev/null 2>&1; then break; fi
    kill -0 "$stub_pid" || { cat "$recording/stub.stderr" >&2; exit 1; }
    sleep .1
done
curl --noproxy '*' -fsS --max-time 2 "$platform_stub_url/health" >/dev/null || {
    printf 'Platform connect stub did not become ready.\n' >&2
    exit 1
}

# Runs COMMAND with the Platform variables set to exactly the given values; an empty value unsets
# the variable so the Factory sees no credentials, no project, or no integrations URL. PORT pins
# the Factory to this slice's port block.
with_platform_env() {
    local secret=$1 project=$2 base_url=$3
    shift 3
    local vars=(-u MASTRA_PLATFORM_ACCESS_TOKEN -u MASTRA_PLATFORM_SECRET_KEY -u MASTRA_PROJECT_ID
        -u MASTRA_INTEGRATIONS_API_URL PORT=4207)
    [[ -z $secret ]] || vars+=("MASTRA_PLATFORM_SECRET_KEY=$secret")
    [[ -z $project ]] || vars+=("MASTRA_PROJECT_ID=$project")
    [[ -z $base_url ]] || vars+=("MASTRA_INTEGRATIONS_API_URL=$base_url")
    env "${vars[@]}" "$@"
}

# record DIR SECRET PROJECT BASE_URL INPUTS
record() {
    local dir=$1 secret=$2 project=$3 base_url=$4 inputs_file=$5
    mkdir -- "$dir"
    with_platform_env "$secret" "$project" "$base_url" "$recorder" app record "$dir" --name platform-connect-tools \
        --http --no-traps --port 4207 --inputs "$inputs_file" --ready 'GET /health' --ready-timeout 30 -- \
        env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
}

# Recording A: no credentials. Recording B: a secret key without a project id.
record "$recording/no-credentials" "" "" "" "$inputs"
record "$recording/no-project-id" "test-platform-secret" "" "" "$inputs"

native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

with_platform_env "" "" "" "$recorder" app replay "$recording/no-credentials" --build "$native" --json \
    > "$recording/no-credentials.json" || {
    cat "$recording/no-credentials.json"
    exit 1
}
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' \
    "$recording/no-credentials.json"

with_platform_env "test-platform-secret" "" "" "$recorder" app replay "$recording/no-project-id" --build "$native" --json \
    > "$recording/no-project-id.json" || {
    cat "$recording/no-project-id.json"
    exit 1
}
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' \
    "$recording/no-project-id.json"

# Each configured mode: record the original against the stub, then replay the candidate against the
# same recording. Every mode must reproduce all cases; the fallback list is printed for the record.
# The Platform path the Factory calls is the same for every mode; only the stub's answer differs.
# `platform-fixture-listed` is left out: a listed connection makes the candidate delegate to the original
# (`native_connect_tools` and `native_tools` return None), and a native-only replay has no original to
# answer it, so its delegated answer cannot be replayed here. Reported as a residual.
for mode in platform-fixture-project platform-fixture-catalog-fail \
    platform-fixture-unauthorized platform-fixture-forbidden platform-fixture-conflict \
    platform-fixture-server-error platform-fixture-unsupported platform-fixture-bad-json \
    platform-fixture-close platform-fixture-hang; do
    dir=$recording/$mode
    mode_start=$(wc -l < "$stub_log")
    record "$dir" "$stub_token" "$mode" "$platform_stub_url" "$configured_inputs"
    jq -se --arg project "$mode" 'any(.[]; .method == "GET" and .path == ("/v2/projects/" + $project + "/connections")
                                  and .authorization_present == true)' \
        < <(tail -n "+$((mode_start + 1))" "$stub_log") >/dev/null || {
        printf 'The original did not make the authenticated Platform list request for %s.\n' "$mode" >&2
        exit 1
    }

    replay_start=$(wc -l < "$stub_log")
    with_platform_env "$stub_token" "$mode" "$platform_stub_url" "$recorder" app replay "$dir" \
        --build "$native" --json > "$dir.json" || {
        cat "$dir.json"
        exit 1
    }
    jq -e --argjson count "$configured_count" '.total == $count and .passed == .total' "$dir.json"
    printf '%s fallback: ' "$mode"
    jq -c '.fallback.names' "$dir.json"
    # The candidate makes the authenticated list request itself in every mode.
    jq -se --arg project "$mode" 'any(.[]; .method == "GET" and .path == ("/v2/projects/" + $project + "/connections")
                                  and .authorization_present == true)' \
        < <(tail -n "+$((replay_start + 1))" "$stub_log") >/dev/null || {
        printf 'The candidate did not make the authenticated Platform list request for %s.\n' "$mode" >&2
        exit 1
    }
done
