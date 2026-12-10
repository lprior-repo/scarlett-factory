#!/usr/bin/env bash
# Record the incident.io, Vanta and audit-portal routes against the original lab
# (where none of those integrations is installed) and replay them natively.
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
        printf 'Run the incident/vanta/audit replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/incident-vanta-audit-replay.XXXXXX")
printf 'Incident/Vanta/Audit routes replay: %s\n' "$recording"
inputs=$source_dir/incident-vanta-audit-routes-inputs.jsonl

record() {
    mkdir -- "$1"
    "$recorder" app record "$1" --name incident-vanta-audit --http --no-traps \
        --port 4204 --inputs "$2" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" \
        DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes PORT=4204 HOST=127.0.0.1 \
        MASTRA_AUTO_REFRESH_PROVIDERS=false MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 \
        npm --prefix "$lab" run dev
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
