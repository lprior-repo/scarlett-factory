#!/usr/bin/env bash
# Run inside the disposable lab after loading the original schema and project fixture.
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
root=$(mktemp -d "${TMPDIR:-/tmp}/attention-bulk-replay.XXXXXX")
printf 'Attention read-all replay: %s\n' "$root"
native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
server=
stop() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
cleanup() {
    stop
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
DELETE FROM factory_attention_receipts AS r
USING factory_deferred_decisions AS d
WHERE r.source_id = d.id::text
  AND (d.idempotency_key LIKE 'read-all-%' OR d.idempotency_key LIKE 'parity-attention-%');
DELETE FROM factory_deferred_decisions
WHERE idempotency_key LIKE 'read-all-%' OR idempotency_key LIKE 'parity-attention-%';
COMMIT;
SQL
}
trap cleanup EXIT

capture() {
    local label=$1
    shift
    setsid env PORT=44313 "$@" >"$root/$label.log" 2>&1 &
    server=$!
    local ready=no
    for ((attempt=0; attempt<120; attempt++)); do
        if curl -fsS --max-time 1 http://127.0.0.1:44313/health >/dev/null 2>&1; then
            ready=yes
            break
        fi
        if ! kill -0 "$server" 2>/dev/null; then break; fi
        sleep .2
    done
    if [[ $ready != yes ]]; then
        tail -n 40 "$root/$label.log" >&2
        exit 1
    fi
    bash "$source_dir/replay-attention-read-all.sh" "$root/$label"
    stop
}

capture original env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
capture candidate "$native"
original=("$root/original/"*.json)
native_cases=("$root/candidate/"*.json)
(( ${#original[@]} == 16 && ${#native_cases[@]} == 16 ))
for case in "${original[@]}"; do
    name=${case##*/}
    diff -u <(jq -S 'del(.request.window)' "$case") \
        <(jq -S 'del(.request.window)' "$root/candidate/$name")
done
printf 'Compared all %s request responses and PostgreSQL snapshots.\n' "${#original[@]}"

jq -c '{name:(input_filename | split("/")[-1] | rtrimstr(".json")), method:"POST", path:(
    "/web/factory/projects/" + .request.project + "/attention/read-all" +
    (if .request.before == null then "" else "?before=" + (.request.before | @uri) end)),
    headers:{accept:"application/json"}}' "${original[@]}" > "$root/inputs.jsonl"
reset() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
        -f "$source_dir/attention-receipts-fixtures.sql" \
        -f <(. "$source_dir/sql/attention-read-all-fixtures.sh"; attention_read_all_fixtures_sql)
}
mkdir "$root/recording"
reset
"$recorder" app record "$root/recording" --name attention-bulk --http --no-traps \
    --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
reset
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/replay.json" || {
    cat "$root/replay.json"
    exit 1
}
jq -e '.total == 16 and .passed == .total and .fallback.names == []' "$root/replay.json"
