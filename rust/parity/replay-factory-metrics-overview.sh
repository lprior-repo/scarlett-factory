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
recording=$(mktemp -d "$lab/factory-metrics-overview-replay.XXXXXX")
printf 'Metrics overview replay: %s\n' "$recording"
export TZ=UTC
fake_now_ms=1768478400000
clock_shim=$recording/fake-clock.so
cc -Wall -shared -fPIC -O2 -o "$clock_shim" "$source_dir/fake-clock.c" -ldl
inputs=$source_dir/factory-metrics-overview-inputs.jsonl
cleanup() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
        -c "DELETE FROM factory_board_items WHERE id = '72000000-0000-4000-8000-0000000000e1'" \
        -c "DELETE FROM factory_work_items WHERE id = '71000000-0000-4000-8000-0000000000e1'"
}
trap cleanup EXIT
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/factory-metrics-overview-fixtures.sql"
"$recorder" app record "$recording" --name factory-metrics-overview --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env LD_PRELOAD="$clock_shim" SCARLETT_PARITY_FAKE_NOW_MS="$fake_now_ms" HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases/http
# Each window is asserted by its day count and its first and last gap-filled throughput day.
# Node's windowStart is max(requested start, first factory run) with the fixture row on 2024-06-15
# below every start, so the throughput span is the exact window.
expect_window() {
    jq -e --argjson days "$2" --arg first "$3" --arg last "$4" \
        '.metrics.daysCovered == $days and .metrics.throughput[0].date == $first and .metrics.throughput[-1].date == $last' \
        "$cases/$1.body" >/dev/null
}
# The pinned clock is 2026-01-15T12:00Z; the original clips `to` to the end of that UTC day (metrics.js parseMetricsRange: windowEnd = min(requested end, endOfToday)).
# Explicit January: `to` is date-only and inclusive, clipped to 2026-01-16 exclusive, so the window is 2026-01-01..2026-01-15.
expect_window metrics-explicit-january 15 2026-01-01 2026-01-15
# `from` after `to` is ignored: the default 30-day window ends at `to`'s last included day (2026-01-10).
expect_window metrics-from-after-to-ignored 30 2025-12-12 2026-01-10
# An unparseable `from` is ignored: default 30-day window ending at the clipped end (2026-01-15).
expect_window metrics-invalid-from-ignored 30 2025-12-17 2026-01-15
# Repeated `from`: the first value wins.
expect_window metrics-duplicate-from-first-wins 15 2026-01-01 2026-01-15
# A start before the 365-day cap is clamped to 2025-01-15 (last included day minus 365 days), 366 days inclusive.
expect_window metrics-over-366-days-clamped 366 2025-01-15 2026-01-15
# A percent-encoded key is decoded by Hono's query parser, so `%66rom` is `from` and applies.
expect_window metrics-percent-encoded-from-key 15 2026-01-01 2026-01-15
# Zoned bounds are exact; `to` is still clipped to 2026-01-16 exclusive, so the window is 2026-01-01..2026-01-15.
expect_window metrics-zone-suffixed-bounds 15 2026-01-01 2026-01-15
# A zoneless `from` fails ZONED_DATETIME_RE and is ignored: default window.
expect_window metrics-zoneless-from-ignored 30 2025-12-17 2026-01-15
# No `from`/`to`: `to` defaults to endOfToday (2026-01-16 exclusive) and `from` to 29 days before the last included day.
expect_window metrics-default-window-clock-pinned 30 2025-12-17 2026-01-15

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
