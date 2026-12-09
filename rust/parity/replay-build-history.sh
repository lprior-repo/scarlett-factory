#!/usr/bin/env bash
# Run after project-storage-fixtures.sql in the isolated PostgreSQL lab.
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
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The build replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the build replay with only loopback networking.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "${TMPDIR:-/tmp}/build-history-replay.XXXXXX")
printf 'Local build recording: %s\n' "$recording"

snapshot() {
    psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -c '
        SELECT id, active_template_id, active_template_heads, last_build_id,
               last_build_heads, last_build_inputs, last_build_attempted_at, last_push_build_at
        FROM factory_projects ORDER BY id'
}
snapshot >"$recording/before.tsv"
"$recorder" app record "$recording" --name local-builds --http --no-traps \
    --inputs "$source_dir/build-history-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
snapshot >"$recording/original.tsv"
diff -u "$recording/before.tsv" "$recording/original.tsv"

http=$recording/rust/app-cases/http
for case_file in "$http"/*.toml; do
    name=${case_file##*/}
    expected='{"error":"no_builds"}'
    case $name in
        *-other-organization.toml|*-unknown-project.toml|*-malformed-id.toml)
            expected='{"error":"Project not found"}' ;;
    esac
    grep -Fxq 'status = 404' "$case_file"
    [[ $(<"${case_file%.toml}.body") == "$expected" ]]
done

wrapper=$recording/native
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' \
    "$candidate" >"$wrapper"
chmod +x "$wrapper"
report=$recording/replay.json
"$recorder" app replay "$recording" --build "$wrapper" --json >"$report" || {
    cat -- "$report"
    exit 1
}
cat -- "$report"
jq -e '.passed == 17 and .total == 17 and .fallback.names == []' "$report"
snapshot >"$recording/native.tsv"
diff -u "$recording/before.tsv" "$recording/native.tsv"
printf 'PASS: all local build routes replayed without modifying build metadata.\n'
