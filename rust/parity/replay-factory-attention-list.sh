#!/usr/bin/env bash
# Run only in the warmed, disposable Factory recording lab.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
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
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
root=$(mktemp -d "${TMPDIR:-/tmp}/attention-list-replay.XXXXXX")
printf 'Attention list replay: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'

psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
    -f <(. "$source_dir/sql/attention-get-fixtures.sh"; attention_get_fixtures_sql) -f <(. "$source_dir/sql/attention-get-edge-fixtures.sh"; attention_get_edge_fixtures_sql)
cat "$source_dir/attention-get-local-inputs.jsonl" "$source_dir/attention-get-edge-inputs.jsonl" > "$root/inputs.jsonl"
mkdir "$root/recording"
"$recorder" app record "$root/recording" --name factory-attention-list --http --no-traps \
    --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev

http="$root/recording/rust/app-cases/http"
jq -e '(.items | length) == 2 and all(.items[]; .title | startswith("aaaaaaaaaa"))' \
    "$http/attention-edge-search-200-utf16-units.body" > /dev/null
jq -e '(.items | length) == 1 and .items[0].archived and .items[0].read' \
    "$http/attention-edge-archived-receipt-survives.body" > /dev/null

native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/replay.json" || {
    cat "$root/replay.json"
    exit 1
}
jq -e '.total == 60 and .passed == .total and .fallback.names == []' "$root/replay.json"
