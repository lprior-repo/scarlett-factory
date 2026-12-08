#!/usr/bin/env bash
# Malformed work-item JSON shapes: the original's recorded responses, replayed against native.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)

if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING_RECORDER CANDIDATE_DEV\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The malformed-shape replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the malformed-shape replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/work-item-malformed-replay.XXXXXX")
printf 'Malformed-shape recording: %s\n' "$recording"
export TZ=UTC
server=''
base=''
stop_server() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=''
    fi
}
trap stop_server EXIT

start_server() {
    local label=$1 port=$2
    shift 2
    base=http://127.0.0.1:$port
    PORT=$port RUST_ANYTHING_FALLBACK_JOURNAL="$recording/$label.journal" \
        setsid "$@" >"$recording/$label.log" 2>&1 &
    server=$!
    for ((attempt=0; attempt<100; attempt++)); do
        if curl -fsS --max-time 2 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$server" || break
        sleep 0.2
    done
    cat -- "$recording/$label.log" >&2
    return 1
}

psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/work-item-malformed-fixtures.sh"; work_item_malformed_fixtures_sql)

# The original seeds the Work board on its first board read; the activity read requires it
# (see replay-work-item-scopes.sh: activity_list boards read before verify_activity).
start_server original 4131 env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
for project in e0 e1 e2 e3 e4 e5 e6 e7 e8 e9 ea eb ec; do
    curl -fsS --max-time 10 -o /dev/null \
        "$base/web/factory/projects/a1000000-0000-4000-8000-0000000000$project/boards"
done
stop_server

cp -- "$source_dir/work-item-malformed-inputs.jsonl" "$recording/inputs.jsonl"
"$recorder" app record "$recording" --name work-item-malformed --http --no-traps \
    --inputs "$recording/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
report=$recording/replay.json
"$recorder" app replay "$recording" --build "$candidate" --json > "$report" || true
# 83 = the 78 malformed shapes, the three cold-project activity reads (ed, ee, ef: no Work board pre-seed),
# and two truthy non-string actors (f0, f1) that native forwards to the Node fallback.
delegated=$(jq -sc '[.[].name | select(endswith("-delegated"))] | sort' "$recording/inputs.jsonl")
jq -e --argjson delegated "$delegated" \
    '.passed == .total and .total == 83 and (.fallback.names | sort) == $delegated' "$report" >/dev/null || {
    jq -c '.failures[:30][]' "$report" >&2
    exit 1
}
printf 'Malformed work-item shapes matched the original.\n'
