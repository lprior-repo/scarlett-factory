#!/usr/bin/env bash
# Run inside the disposable lab without Mastra Platform credentials or with credentials but no
# MASTRA_PROJECT_ID. Configured Factories proxy to the original and are not covered here.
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

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/platform-connect-tools-replay.XXXXXX")
printf 'Platform connect-tools replay: %s\n' "$recording"
inputs=$source_dir/platform-connect-tools-inputs.jsonl
count=$(wc -l < "$inputs")

# Runs COMMAND with the Platform variables set to exactly the given values; an empty value unsets
# the variable so the Factory sees no credentials or no project.
with_platform_env() {
    local secret=$1 project=$2
    shift 2
    local vars=(-u MASTRA_PLATFORM_ACCESS_TOKEN -u MASTRA_PLATFORM_SECRET_KEY -u MASTRA_PROJECT_ID)
    [[ -z $secret ]] || vars+=("MASTRA_PLATFORM_SECRET_KEY=$secret")
    [[ -z $project ]] || vars+=("MASTRA_PROJECT_ID=$project")
    env "${vars[@]}" "$@"
}

record() {
    local dir=$1 secret=$2 project=$3
    mkdir -- "$dir"
    with_platform_env "$secret" "$project" "$recorder" app record "$dir" --name platform-connect-tools \
        --http --no-traps --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- \
        env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
}

# Recording A: no credentials. Recording B: a secret key without a project id.
record "$recording/no-credentials" "" ""
record "$recording/no-project-id" "test-platform-secret" ""

native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

with_platform_env "" "" "$recorder" app replay "$recording/no-credentials" --build "$native" --json \
    > "$recording/no-credentials.json" || {
    cat "$recording/no-credentials.json"
    exit 1
}
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' \
    "$recording/no-credentials.json"

with_platform_env "test-platform-secret" "" "$recorder" app replay "$recording/no-project-id" --build "$native" --json \
    > "$recording/no-project-id.json" || {
    cat "$recording/no-project-id.json"
    exit 1
}
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' \
    "$recording/no-project-id.json"
