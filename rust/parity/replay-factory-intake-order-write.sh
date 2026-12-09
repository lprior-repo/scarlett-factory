#!/usr/bin/env bash
# Run against the warmed, loopback-only Factory parity lab.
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
        printf 'Run with only loopback in an isolated network namespace.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
proof=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-order-write-replay.XXXXXX")
printf 'Intake order write replay: %s\n' "$proof"
export TZ=UTC
unset SCARLETT_PARITY_NATIVE_ONLY FACTORY_INTAKE_EVALUATOR
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
port=4127
base=http://127.0.0.1:$port
project1=/web/factory/projects/e3100000-0000-4000-8000-000000000001/intake-order
inputs=$proof/inputs.jsonl
cp -- "$source_dir/factory-intake-order-write-inputs.jsonl" "$inputs"
jq -cn --arg path "$project1" '
    def edit($name; $keys): {name:$name,method:"PUT",path:$path,body:({boardKeys:$keys}|tojson)};
    edit("order-key-unicode-limit"; [[range(128)|"😀"]|join("")]),
    edit("order-key-unicode-over-limit"; [[range(129)|"😀"]|join("")]),
    edit("order-keys-over-limit"; [range(10001)|tostring])' >> "$inputs"

psql_local() { psql "$DATABASE_URL" -XAtq -F $'\t' -v ON_ERROR_STOP=1 "$@"; }
reset() {
    psql_local -c "DELETE FROM audit_events WHERE factory_project_id LIKE 'e3100000-%' AND action IN ('factory.intake_order.updated','factory.intake_order.evaluator_updated');"
    psql_local -f "$source_dir/factory-intake-order-fixtures.sql"
}
server=
stop_server() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
cleanup() { stop_server; reset; }
trap cleanup EXIT

reset
recording=$proof/http
mkdir -- "$recording"
"$recorder" app record "$recording" --name factory-intake-order-write --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases/http
jq -e '[.boards[].boardKey] == ["work","new","zebra","alpha"] and .origin == "explicit"
       and .evaluator == "route-list" and .comparison == {compared:200,differing:0,notRouted:0}' \
    "$cases/order-save-and-switch.body" >/dev/null
jq -e '[.boards[].boardKey] == ["review","work"] and .origin == "explicit"' \
    "$cases/order-board-only-keeps-retired-review.body" >/dev/null
jq -e '.error == "intake_order_set_mismatch"' "$cases/order-key-unicode-limit.body" >/dev/null
jq -e '.message == "boardKeys.0: Too big: expected string to have <=128 characters"' \
    "$cases/order-key-unicode-over-limit.body" >/dev/null
jq -e '.message == "boardKeys: Too big: expected array to have <=10000 items"' \
    "$cases/order-keys-over-limit.body" >/dev/null
reset
"$recorder" app replay "$recording" --build "$native" --json > "$recording/native.json" || {
    cat -- "$recording/native.json"
    exit 1
}
total=$(jq -s length "$inputs")
jq -e --argjson total "$total" '.total == $total and .passed == .total and .fallback.names == []' \
    "$recording/native.json" >/dev/null
printf 'PASS local intake order writes: %s HTTP cases, zero fallback\n' "$total"

serve() {
    local output=$1
    shift
    PORT=$port setsid "$@" > "$output" 2>&1 & server=$!
    for ((tries=0; tries<90; tries++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$server" 2>/dev/null || break
        sleep 0.25
    done
    cat -- "$output" >&2
    return 1
}
call() {
    local dir=$1 name=$2 path=$3 payload=$4
    curl -sS --max-time 10 --request PUT -H 'Content-Type: application/json' -H "Origin: $base" \
        -H 'User-Agent: IntakeParity/1.0' --data-binary "$payload" --output "$dir/$name.body" \
        --write-out '%{http_code}\n' "$base$path" > "$dir/$name.status"
}
snapshot() {
    psql_local <<'SQL'
SELECT 'lock', to_jsonb(l) - 'id' - 'locked_at'
FROM factory_intake_route_locks l WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%'
ORDER BY factory_project_id;
SELECT 'audit', to_jsonb(a) - 'id' - 'occurred_at'
FROM audit_events a WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%'
AND action IN ('factory.intake_order.updated','factory.intake_order.evaluator_updated')
ORDER BY factory_project_id, action, metadata;
SQL
}
exercise() {
    local dir=$1
    mkdir -- "$dir"
    call "$dir" conflict "$project1" '{"boardKeys":["alpha","zebra","work"],"evaluator":"route-list"}'
    call "$dir" forced "$project1" '{"boardKeys":["work","new","zebra","alpha"],"evaluator":"route-list"}'
    call "$dir" repeated "$project1" '{"evaluator":"route-list"}'
    call "$dir" board-only "${project1/000001/000005}" '{"boardKeys":["review","work"]}'
    [[ $(<"$dir/conflict.status") == 409 && $(<"$dir/forced.status") == 200 &&
       $(<"$dir/repeated.status") == 200 && $(<"$dir/board-only.status") == 200 ]]
    jq -e '.evaluator == "intake-order" and .evaluatorSource == "env" and .projectEvaluator == "route-list"' \
        "$dir/forced.body" >/dev/null
    jq -e '.origin == "explicit" and .projectEvaluator == null and [.boards[].boardKey] == ["review","work"]' \
        "$dir/board-only.body" >/dev/null
    snapshot > "$dir/state.tsv"
}
reset
export FACTORY_INTAKE_EVALUATOR=intake-order
serve "$proof/original.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
exercise "$proof/original"
stop_server
reset
serve "$proof/native.log" "$native"
exercise "$proof/native"
stop_server
for name in conflict forced repeated board-only; do
    diff -u "$proof/original/$name.status" "$proof/native/$name.status"
    diff -u <(jq -S . "$proof/original/$name.body") <(jq -S . "$proof/native/$name.body")
done
diff -u -- "$proof/original/state.tsv" "$proof/native/state.tsv"
awk -F '\t' '$1 == "audit" {print $2}' "$proof/native/state.tsv" | jq -es '
    length == 3 and all(.[]; .actor_id == "local" and .context.userAgent == "IntakeParity/1.0")
    and (map(select(.action == "factory.intake_order.evaluator_updated") | .metadata.before) == ["intake-order"])
' >/dev/null
printf 'PASS persisted intake order, forced evaluator and audits; refusal and unchanged evaluator made no audit\n'
