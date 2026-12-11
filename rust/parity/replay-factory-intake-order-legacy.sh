#!/usr/bin/env bash
# Legacy (dry-run) intake order read/write and reroute preview over the frozen work_items table.
# Run against a freshly created disposable database (dry-run refuses split board items).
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
        printf 'Run with only loopback in an isolated network namespace.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
proof=$(mktemp -d "$lab/factory-intake-order-legacy-replay.XXXXXX")
printf 'Intake order legacy replay: %s\n' "$proof"
export TZ=UTC
unset SCARLETT_PARITY_NATIVE_ONLY FACTORY_INTAKE_EVALUATOR
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
inputs=$source_dir/factory-intake-order-legacy-inputs.jsonl

bootstrap=$proof/bootstrap
mkdir -- "$bootstrap"
intake_order=/web/factory/projects/a1000000-0000-4000-8000-000000000001/intake-order
jq -cn --arg path "$intake_order" '{name:"legacy-schema-bootstrap",method:"GET",path:"/health"},{name:"legacy-order-boards",method:"GET",path:$path}' > "$proof/bootstrap.jsonl"
psql_local() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
reset() {
    psql_local -c "DELETE FROM audit_events WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000001' AND action LIKE 'factory.intake_%';
        DELETE FROM factory_intake_route_locks WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000001';"
    psql_local -f <(. "$source_dir/sql/factory-work-item-legacy-delete-fixtures.sh"; factory_work_item_legacy_delete_fixtures_sql)
}
schema=$proof/schema
mkdir -- "$schema"
jq -cn '{name:"legacy-schema-bootstrap",method:"GET",path:"/health"}' > "$proof/schema.jsonl"
MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run "$recorder" app record "$schema" --name factory-intake-order-legacy-schema \
    --http --no-traps --inputs "$proof/schema.jsonl" --ready 'GET /health' --ready-timeout 60 -- \
    env HOME="$ORIGINAL_HOME" GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
reset
MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run "$recorder" app record "$bootstrap" --name factory-intake-order-legacy-bootstrap \
    --http --no-traps --inputs "$proof/bootstrap.jsonl" --ready 'GET /health' --ready-timeout 60 -- \
    env HOME="$ORIGINAL_HOME" GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
keys=$(jq -c '[.boards[].boardKey] | reverse' "$bootstrap/rust/app-cases/http/legacy-order-boards.body")
jq -e 'length > 0' <<<"$keys" >/dev/null
inputs=$proof/inputs.jsonl
jq -c --argjson keys "$keys" 'if .name == "order-legacy-put-board-keys" then .body = ({boardKeys: $keys, evaluator: "route-list"} | tojson) else . end' "$source_dir/factory-intake-order-legacy-inputs.jsonl" > "$inputs"
reset
recording=$proof/http
mkdir -- "$recording"
MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run "$recorder" app record "$recording" --name factory-intake-order-legacy --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 60 -- env HOME="$ORIGINAL_HOME" GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases/http
jq -e --argjson keys "$keys" '(.boards | map(.boardKey)) == $keys and .evaluator == "route-list"' "$cases/order-legacy-put-board-keys.body" >/dev/null || {
    cat -- "$cases/order-legacy-put-board-keys.body"
    exit 1
}
reset
"$recorder" app replay "$recording" --build "$native" --json > "$recording/native.json" || {
    cat -- "$recording/native.json"
    exit 1
}
total=$(jq -s length "$inputs")
jq -e --argjson total "$total" '.total == $total and .passed == .total and .fallback.names == []' \
    "$recording/native.json" >/dev/null
printf 'PASS legacy dry-run intake order read, write, reroute preview: %s HTTP cases, zero fallback\n' "$total"
