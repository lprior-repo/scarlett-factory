#!/usr/bin/env bash
# Slack connect routes and channel accounts: the shipped original registers no Slack
# integration, so the connect/slack OIDC entries fall through to the SPA welcome page,
# the channel-account writes 404, the OPTIONS preflight answers CORS, and a foreign
# Host navigation redirects to /signin. Records the original and replays the native
# candidate with Node off PATH.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RECORDER CANDIDATE\n' "${0##*/}" >&2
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
        printf 'Run the Slack connect routes replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/slack-connect-routes-replay.XXXXXX")
printf 'Slack connect routes replay: %s\n' "$recording"
inputs=$source_dir/slack-connect-routes-inputs.jsonl

mkdir -- "$recording/original"
"$recorder" app record "$recording/original" --name slack-connect-routes --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 120 -- \
    env HOME="$ORIGINAL_HOME" GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/original/rust/app-cases/http
count=$(wc -l < "$inputs")
for name in \
    slack-connect-entry-html \
    slack-connect-entry-json \
    slack-oidc-start \
    slack-oidc-callback \
    channel-accounts-post \
    channel-accounts-delete \
    channel-accounts-default-factory-get \
    channel-accounts-default-factory-patch \
    channel-accounts-options \
    channel-accounts-default-factory-foreign-html; do
    [[ -f $cases/$name.body ]] || { printf 'Missing recorded body for %s\n' "$name" >&2; exit 1; }
done
"$recorder" app replay "$recording/original"

native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$recording/original" --build "$native" --json > "$recording/native.json" || {
    cat "$recording/native.json"
    exit 1
}
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$recording/native.json"