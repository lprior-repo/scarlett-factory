#!/usr/bin/env bash
# Jira direct routes with the Jira integration not installed (the lab installs GitHub and GitLab only).
# The original answers these paths as unregistered: JSON-accepting requests get its plain 404, HTML-accepting requests get the SPA shell.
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
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/jira-routes-replay.XXXXXX")
printf 'Jira routes replay: %s\n' "$recording"
inputs=$source_dir/jira-routes-inputs.jsonl

record() {
    mkdir -- "$1"
    "$recorder" app record "$1" --name jira-routes --http --no-traps \
        --inputs "$2" --ready 'GET /health' --ready-timeout 120 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
}

record "$recording/native" "$inputs"
native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$recording/native" --build "$native" --json > "$recording/native.json" || {
    cat "$recording/native.json"
    exit 1
}
count=$(wc -l < "$inputs")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$recording/native.json"
