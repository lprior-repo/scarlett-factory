#!/usr/bin/env bash
# Run inside the disposable lab. Records the original Node/Mastra tool-approval routes over the
# shared inputs, then replays them against the native build with no Node fallback.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RECORDER NATIVE_RUST_ANYTHING\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:-}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run tool-approval replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
root=$(mktemp -d "$lab/tool-approval-replay.XXXXXX")
printf 'Tool approval replay: %s\n' "$root"
inputs=$source_dir/factory-mastra-api-tool-approval-inputs.jsonl
total=$(wc -l < "$inputs")
export TZ=UTC PGOPTIONS='-c timezone=UTC'

"$recorder" app record "$root" --name tool-approval --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- \
    env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev

native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

"$recorder" app replay "$root" --build "$native" --json > "$root/replay.json" || {
    cat "$root/replay.json"
    exit 1
}
jq -e --argjson total "$total" '.total == $total and .passed == .total and .fallback.names == []' "$root/replay.json" >/dev/null
printf 'tool approval: %s recorded routes replayed natively with no fallback\n' "$total"
