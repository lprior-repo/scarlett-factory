#!/usr/bin/env bash
# Run inside the warmed Factory lab's loopback-only namespace.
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
        printf 'Run the agent-controller replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/agent-controller-discovery-replay.XXXXXX")
printf 'Agent controller discovery replay: %s\n' "$recording"
export TZ=UTC
inputs=$source_dir/factory-mastra-api-agent-controller-inputs.jsonl
psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -f "$source_dir/factory-agent-controller-reach-fixtures.sql" >/dev/null
"$recorder" app record "$recording" --name agent-controller-discovery --http --no-traps \
    --normalize uuids \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 60 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false MASTRA_TELEMETRY_DISABLED=1 npm --prefix "$lab" run dev

"$recorder" app replay "$recording"
report=$recording/replay.json
native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$recording" --build "$native" --json > "$report" || {
    cat -- "$report"
    exit 1
}
count=$(wc -l < "$inputs")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$report"
