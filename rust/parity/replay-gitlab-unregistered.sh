#!/usr/bin/env bash
# Run inside the isolated replay runner with no GitLab token configured.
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
        printf 'Run the GitLab unregistered replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/gitlab-unregistered-replay.XXXXXX")
printf 'GitLab unregistered replay: %s\n' "$recording"
inputs=$source_dir/gitlab-unregistered-inputs.jsonl

record() {
    mkdir -- "$1"
    "$recorder" app record "$1" --name gitlab-unregistered --http --no-traps \
        --inputs "$2" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
}

# Recorded against the shipped original with no GitLab token; the recorded
# bodies are the oracle, so no expected body is hand-written here.
record "$recording/native" "$inputs"
"$recorder" app replay "$recording/native"
# The candidate creates the fallback log at startup and appends one line per
# request that reaches the original proxy. Zero lines means no Node fallback.
fallback_log=$recording/fallback.log
native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes RUST_ANYTHING_FALLBACK_LOG=%q\nexec %q "$@"\n' "$fallback_log" "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$recording/native" --build "$native" --json > "$recording/native.json" || {
    cat "$recording/native.json"
    exit 1
}
count=$(wc -l < "$inputs")
jq -e --argjson count "$count" '.total == $count and .passed == .total' "$recording/native.json"
test -f "$fallback_log" || {
    printf 'Fallback log was not created; the candidate did not arm fallback reporting.\n' >&2
    exit 1
}
if [[ -s $fallback_log ]]; then
    printf 'Node fallback reached by the GitLab unregistered replay:\n' >&2
    cat "$fallback_log" >&2
    exit 1
fi
