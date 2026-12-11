#!/usr/bin/env bash
# Run inside the warmed Factory lab's loopback-only namespace.
# Skips project-storage-fixtures.sql: this replay owns every installation and intake setting it reads.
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
recording=$(mktemp -d "$lab/factory-intake-catalog-reads-replay.XXXXXX")
printf 'Intake catalog reads replay: %s\n' "$recording"
export TZ=UTC
export GITHUB_ACCESS_TOKEN=offline-oracle-token FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=oracle-local-only
fixtures=$source_dir/factory-intake-catalog-reads-fixtures.sql
cleanup() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 \
        -c "DELETE FROM source_control_repositories WHERE id::text LIKE 'd9200000-%'" \
        -c "DELETE FROM source_control_installations WHERE id::text LIKE 'd9100000-%'" \
        -c "DELETE FROM intake_org_settings WHERE org_id = 'local'"
}
trap cleanup EXIT
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$fixtures"
inputs=$source_dir/factory-intake-catalog-reads-inputs.jsonl
"$recorder" app record "$recording" --name factory-intake-catalog-reads --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases/http

expect() {
    jq -e "$1" "$2" >/dev/null || { printf 'Intake catalog expectation failed: %s\n' "$2" >&2; head -c 2000 -- "$2" >&2; printf '\n' >&2; exit 1; }
}
# Replay-owned rows, in insertion order; the byte comparison below covers every other row the original returns.
expect '[.sources[] | select(.id | startswith("d9200000-")) | [.integrationId, .id, .name, .type, .metadata.defaultBranch]] == [
    ["github","d9200000-0000-4000-8000-000000000001","acme/one","repository","main"],
    ["github","d9200000-0000-4000-8000-000000000002","acme/two","repository","release"],
    ["github","d9200000-0000-4000-8000-000000000003","beta-labs/tool","repository","main"]]
    and all(.sources[]; .integrationId == "github")
    and all(.sources[]; .name != "foreign/hidden" and .name != "gitlab/only")
    and .failures == []' "$cases/sources-default.body"
cmp "$cases/sources-default.body" "$cases/sources-github-query.body"
cmp "$cases/sources-default.body" "$cases/sources-after-config.body"
expect '. == {items:[], nextCursor:null, failures:[]}' "$cases/items-no-selection.body"
expect '. == {error:"invalid_cursor"}' "$cases/items-invalid-cursor.body"
cmp "$cases/items-invalid-cursor.body" "$cases/items-repeated-cursor.body"
cmp "$cases/items-invalid-cursor.body" "$cases/items-disabled-invalid-cursor.body"
expect '. == {config:{github:{enabled:false,sourceIds:null}}}' "$cases/config-disable-github.body"
expect '. == {items:[], nextCursor:null, failures:[]}' "$cases/items-disabled-github.body"
expect '. == {items:[], nextCursor:null, failures:[]}' "$cases/items-enabled-empty-selection.body"

"$recorder" app replay "$recording"
# Restore the fixture state the recording started from, so native-only replay sees the same settings.
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$fixtures"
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
