#!/usr/bin/env bash
# Record unmatched board paths in the loopback-only disposable Factory lab.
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
    printf 'The board path replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the board path replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=scarlett-isolated-replay
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=scarlett-isolated-replay
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
root=$(mktemp -d "${TMPDIR:-/tmp}/board-paths-replay.XXXXXX")
printf 'Board path recording: %s\n' "$root"
inputs=$source_dir/board-path-inputs.jsonl
recording=$root/comparison
native=$root/native
mkdir -p -- "$recording" "$native/rust/app-cases/http"
"$recorder" app record "$recording" --name board-paths --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases
cp -- "$cases/rust-anything.json" "$native/rust/app-cases/"
while read -r name; do
    case "$name" in
        *-delegated)
            grep -Fxq 'status = 200' "$cases/http/$name.toml"
            grep -Fxq 'content-type = "text/html"' "$cases/http/$name.toml"
            continue
            ;;
        *-slashes-in-query)
            jq -e '. == {error:"Project not found"}' "$cases/http/$name.body" >/dev/null
            ;;
        *)
            cmp <(printf '404 Not Found') "$cases/http/$name.body"
            grep -Fxq 'content-type = "text/plain; charset=UTF-8"' "$cases/http/$name.toml"
            ;;
    esac
    grep -Fxq 'status = 404' "$cases/http/$name.toml"
    cp -- "$cases/http/$name."{toml,body} "$native/rust/app-cases/http/"
done < <(jq -r '.name' "$inputs")

replay() {
    local suite=$1 build=$2 count=$3 fallbacks=$4
    local report=$suite/results.json
    "$recorder" app replay "$suite" --build "$build" --json >"$report" || { cat "$report"; return 1; }
    jq -e --argjson count "$count" --argjson fallbacks "$fallbacks" \
        '.total == $count and .passed == .total and (.fallback.names | sort) == $fallbacks' "$report"
}

wrapper=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$wrapper"
chmod +x "$wrapper"
unset SCARLETT_PARITY_NATIVE_ONLY
export PORT=${SCARLETT_PARITY_HTTP_PORT:?} HOST=127.0.0.1
export PATH="$lab/node_modules/.bin:$PATH"
count=$(wc -l < "$inputs")
delegated=$(jq -sc '[.[].name | select(endswith("-delegated"))] | sort' "$inputs")
replay "$recording" "$candidate" "$count" "$delegated"
replay "$native" "$wrapper" "$((count - $(jq 'length' <<<"$delegated")))" '[]'
