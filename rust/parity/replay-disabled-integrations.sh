#!/usr/bin/env bash
# Run inside the disposable lab without Linear, Jira, or Slack configured.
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
        printf 'Run the integration status replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "${TMPDIR:-/tmp}/integration-status-replay.XXXXXX")
printf 'Integration status replay: %s\n' "$recording"
inputs=$source_dir/disabled-integration-status-inputs.jsonl

record() {
    mkdir -- "$1"
    "$recorder" app record "$1" --name integration-status --http --no-traps \
        --inputs "$2" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
}

# Every input, including the custom-Host cases, is recorded against the original
# and compared with the native replay below; no native-only expectation is used.
record "$recording/native" "$inputs"
cases=$recording/native/rust/app-cases/http
jq -e '.reason == "missing_config" and .diagnostics == {linearAppConfigured:false,factoryAuthEnabled:true,appDbConfigured:true}' "$cases/linear-status-absent-loopback.body" >/dev/null
jq -e '.reason == "missing_config" and .diagnostics == {jiraConfigured:false,factoryAuthEnabled:true,appDbConfigured:true}' "$cases/jira-status-absent-loopback.body" >/dev/null
jq -e '. == {accounts:[],canConnect:false,reason:"not_registered"}' "$cases/channel-accounts-absent-loopback.body" >/dev/null
cmp "$cases/linear-status-absent-loopback.body" "$cases/linear-status-html-accept-loopback-stays-json.body"
cmp "$cases/jira-status-absent-loopback.body" "$cases/jira-status-foreign-org-header-without-token-ignored.body"
cmp "$cases/channel-accounts-absent-loopback.body" "$cases/channel-accounts-query-string-ignored.body"
"$recorder" app replay "$recording/native"
native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_ABSENT_INTEGRATION_STATUS=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$recording/native" --build "$native" --json > "$recording/native.json" || {
    cat "$recording/native.json"
    exit 1
}
count=$(wc -l < "$inputs")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$recording/native.json"

comparison_inputs=$inputs
record "$recording/comparison" "$comparison_inputs"
SCARLETT_PARITY_ABSENT_INTEGRATION_STATUS=yes "$recorder" app replay "$recording/comparison" \
    --build "$candidate" --json > "$recording/comparison.json" || {
    cat "$recording/comparison.json"
    exit 1
}
count=$(wc -l < "$comparison_inputs")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$recording/comparison.json"
