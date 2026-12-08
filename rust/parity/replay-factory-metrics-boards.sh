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
        printf 'Run the metrics replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/factory-metrics-boards-replay.XXXXXX")
printf 'Metrics custom-board replay: %s\n' "$recording"
export TZ=UTC
fake_now_ms=1768478400000
clock_shim=$recording/fake-clock.so
cc -Wall -shared -fPIC -O2 -o "$clock_shim" "$source_dir/fake-clock.c" -ldl
inputs=$source_dir/factory-metrics-boards-inputs.jsonl
cleanup() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
        -c "DELETE FROM factory_board_items WHERE factory_project_id = 'e4400000-0000-4000-8000-000000000001'" \
        -c "DELETE FROM factory_work_item_sources WHERE factory_project_id = 'e4400000-0000-4000-8000-000000000001'" \
        -c "DELETE FROM factory_work_items WHERE factory_project_id = 'e4400000-0000-4000-8000-000000000001'" \
        -c "DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = 'e4400000-0000-4000-8000-000000000001'" \
        -c "DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id = 'e4400000-0000-4000-8000-000000000001'" \
        -c "DELETE FROM factory_projects WHERE id = 'e4400000-0000-4000-8000-000000000001'"
}
trap cleanup EXIT
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/factory-metrics-boards-fixtures.sql"
"$recorder" app record "$recording" --name factory-metrics-boards --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env LD_PRELOAD="$clock_shim" SCARLETT_PARITY_FAKE_NOW_MS="$fake_now_ms" HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev

"$recorder" app replay "$recording"
report=$recording/replay.json
native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes LD_PRELOAD=%q SCARLETT_PARITY_FAKE_NOW_MS=%q\nexec %q "$@"\n' "$clock_shim" "$fake_now_ms" "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$recording" --build "$native" --json > "$report" || {
    cat -- "$report"
    exit 1
}
count=$(wc -l < "$inputs")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$report"
