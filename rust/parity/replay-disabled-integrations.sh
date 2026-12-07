#!/usr/bin/env bash
# Run inside the disposable lab without Linear, Jira, or Slack configured.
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
        printf 'Run the integration status replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/integration-status-replay.XXXXXX")
printf 'Integration status replay: %s\n' "$recording"
inputs=$source_dir/disabled-integration-status-inputs.jsonl

record() {
    mkdir -- "$1"
    "$recorder" app record "$1" --name integration-status --http --no-traps \
        --inputs "$2" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
}

# Rust Anything writes its transport authority as Host; test the two custom
# Host cases with curl below.
jq -c 'select(.name | contains("-nonloopback-") | not)' "$inputs" > "$recording/native-inputs.jsonl"
record "$recording/native" "$recording/native-inputs.jsonl"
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
count=$(wc -l < "$recording/native-inputs.jsonl")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$recording/native.json"

comparison_inputs=$recording/native-inputs.jsonl
record "$recording/comparison" "$comparison_inputs"
SCARLETT_PARITY_ABSENT_INTEGRATION_STATUS=yes "$recorder" app replay "$recording/comparison" \
    --build "$candidate" --json > "$recording/comparison.json" || {
    cat "$recording/comparison.json"
    exit 1
}
count=$(wc -l < "$comparison_inputs")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$recording/comparison.json"

# Exercise the actual authority guard with no Node process to mask a fallback.
direct_port=$(comm -23 <(seq 20000 60000) <(ss -Htan | awk '{print $4}' | grep -o '[0-9]*$' | sort -u) | shuf -n1)
PORT=$direct_port "$native" > "$recording/direct.log" 2>&1 &
server=$!
stop() {
    kill -TERM "$server"
    wait "$server"
}
trap stop EXIT
url=http://127.0.0.1:$direct_port
curl -fsS --retry 60 --retry-delay 1 --retry-connrefused --retry-max-time 60 \
    --max-time 2 "$url/health" >/dev/null
while IFS=$'\t' read -r name path host accept; do
    status=$(curl -sS --max-time 2 -o "$recording/$name.body" -w '%{http_code}' \
        -H "Host: $host" -H "Accept: $accept" "$url$path")
    [[ $status == 200 ]]
    jq -e '. == {enabled:false,connected:false,workspace:null,reason:"missing_config",diagnostics:{linearAppConfigured:false,factoryAuthEnabled:true,appDbConfigured:true}}' "$recording/$name.body" >/dev/null
    printf '%s: %s\n' "$name" "$status"
done < <(jq -r 'select(.name | contains("-nonloopback-")) | [.name, .path, .headers.Host, .headers.Accept] | @tsv' "$inputs")
