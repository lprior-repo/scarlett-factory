#!/usr/bin/env bash
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/wait-ready.sh"
ORIGINAL_HOME=$(original_home)

if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ||
      ${SCARLETT_PARITY_SOURCE_CONTROL:-} != github,gitlab ]]; then
    printf 'Use the disposable Scarlett database with synthetic GitHub and GitLab integrations.\n' >&2
    exit 2
fi
export GITLAB_ACCESS_TOKEN=scarlett-parity-synthetic-gitlab-token
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the session replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
app=$(realpath -e -- "${SCARLETT_SHIPPED_APP:-$lab}")
recordings=$(realpath -e -- "${SCARLETT_PARITY_RECORDINGS_DIR:-${TMPDIR:-/tmp}}")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$recordings/session-rows-replay.XXXXXX")
printf 'Session rows replay: %s\n' "$recording"
export TZ=UTC SCARLETT_PARITY_COLD_SESSIONS=yes
cold=/web/factory/projects/a1000000-0000-4000-8000-000000000011/session-rows
attached=/web/factory/projects/a1000000-0000-4000-8000-000000000012/session-rows

server=''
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
        setsid "$@" > "$recording/$label.log" 2>&1 &
    server=$!
    wait_ready "$base/health" "$server" || { cat -- "$recording/$label.log" >&2; return 1; }
}

header() {
    awk -v key="$1" 'tolower($1) == key ":" { sub(/^[^:]+:[[:space:]]*/, ""); sub(/\r$/, ""); print }' "$2"
}

verify_snapshot() {
    local label=$1 expected=$2 prefix=$recording/$1 etag strong code pins=() windows=() i
    curl -fsS --max-time 10 -D "$prefix.headers" "$base$cold" > "$prefix.json"
    jq -e --argjson total "$expected" '.total == $total and .matching == $total and
        .groups[0].total == $total and (.groups[0].rows | length) == 5 and
        (.groups[0].rows[2] | .session.sessionId == "scarlett-rows-idle-tie" and
            (.session | has("title") and .title == null) and .updatedAt == "2026-03-07T12:00:00.000Z")' "$prefix.json"
    etag=$(header etag "$prefix.headers")
    [[ $etag == W/\"*\" ]]
    [[ $(header cache-control "$prefix.headers") == 'private, no-cache' ]]
    [[ $(header vary "$prefix.headers") == 'Accept-Encoding, Origin' ]]
    [[ $(header content-type "$prefix.headers") == 'application/json; charset=UTF-8' ]]
    printf '%s\n' "$etag" > "$prefix.etag"
    strong=${etag#W/}
    local tag
    for tag in "$etag" "\"absent\", $strong" '*'; do
        code=$(curl -sS --max-time 10 -D "$prefix.304.headers" -o "$prefix.304" \
            -w '%{http_code}' -H "If-None-Match: $tag" "$base$cold")
        [[ $code == 304 && ! -s $prefix.304 ]]
        [[ $(header etag "$prefix.304.headers") == "$etag" ]]
        [[ $(header cache-control "$prefix.304.headers") == 'private, no-cache' ]]
    done
    curl -fsS --max-time 10 --compressed -H 'Accept-Encoding: gzip;q=0' \
        -H 'If-None-Match: "absent"' -D "$prefix.gz.headers" "$base$cold" > "$prefix.decoded"
    [[ $(header content-encoding "$prefix.gz.headers") == gzip ]]
    [[ $(header etag "$prefix.gz.headers") == "$etag" ]]
    cmp -- "$prefix.json" "$prefix.decoded"

    for ((i=0; i<100; i++)); do pins+=(--data-urlencode 'pin=scarlett-rows-user-main'); done
    curl -fsS --max-time 10 -G "${pins[@]}" "$base$cold" |
        jq -e '.groups[0].rows[0] | .session.sessionId == "scarlett-rows-user-main" and .pinned'
    code=$(curl -sS --max-time 10 -G "${pins[@]}" --data-urlencode 'pin=scarlett-rows-user-main' \
        -o "$prefix.invalid" -w '%{http_code}' "$base$cold")
    [[ $code == 400 ]]
    jq -e '. == {error:"invalid_session_rows_query"}' "$prefix.invalid"

    for ((i=0; i<64; i++)); do windows+=(--data-urlencode "window=group:$i:500"); done
    curl -fsS --max-time 10 -G "${windows[@]}" "$base$cold" | cmp -- "$prefix.json" -
    code=$(curl -sS --max-time 10 -G "${windows[@]}" --data-urlencode 'window=group:64:500' \
        -o "$prefix.invalid" -w '%{http_code}' "$base$cold")
    [[ $code == 400 ]]
    jq -e '. == {error:"invalid_session_rows_query"}' "$prefix.invalid"
}
verify_native_only_case() {
    local name=$1 path=$2 expected_status=$3 prefix="$recording/native-only-$1" status
    status=$(curl -sS --max-time 10 -o "$prefix.body" -w '%{http_code}' "$base$path")
    [[ $status == "$expected_status" ]]
    cmp -- "$cases/$name.body" "$prefix.body"
}
verify_pull_request_rows() {
    local prefix=$recording/$1
    curl -fsS --max-time 10 "$base$attached?source=board%3Awork&groupBy=board" > "$prefix.pr.json"
    jq -e 'any(.groups[].rows[]; .session.sessionId == "scarlett-rows-pr-standalone" and
        .itemId == "72100000-0000-4000-8000-000000000002" and
        .card.id == "72100000-0000-4000-8000-000000000002" and
        .pullRequest == {provider:"github",number:41,status:"draft",draft:true,url:"https://github.com/rows/alpha/pull/41"})' "$prefix.pr.json"
    curl -fsS --max-time 10 "$base$attached?children=true&source=board%3Awork" > "$prefix.attached-pr.json"
    jq -e 'any(.groups[].rows[]; .itemId == "72100000-0000-4000-8000-000000000001" and
        .status == "done" and
        .pullRequest == {provider:"github",number:42,status:"merged",draft:false,url:"https://github.com/rows/alpha/pull/42"} and
        .cardStatus == "done" and
        ([.session.sessionId, .childRows[].session.sessionId] | sort) == ["scarlett-rows-card-exec", "scarlett-rows-card-plan"])' \
        "$prefix.attached-pr.json"
}

psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -v SESSION_ROWS_PR=1 -f "$source_dir/session-rows-fixtures.sql"
start_server original 4127 env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$app" run dev
verify_snapshot original 8
curl -fsS --max-time 10 "$base$attached" |
    jq -e 'any(.groups[].rows[]; (.cardSessionIds // []) | sort == ["scarlett-rows-card-exec", "scarlett-rows-card-plan"])'
verify_pull_request_rows original
stop_server

"$recorder" app record "$recording" --name session-rows --http --no-traps \
    --inputs "$source_dir/session-rows-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 120 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$app" run dev
cases=$recording/rust/app-cases/http
jq -e '.total == 0 and .matching == 0 and .groups == [] and .boards == [] and .owners == []' \
    "$cases/rows-empty-project.body" >/dev/null
"$recorder" app replay "$recording"
report=$recording/replay.json
"$recorder" app replay "$recording" --build "$candidate" --json > "$report" || {
    cat -- "$report"
    exit 1
}
jq -e '.passed == 44 and .total == 44 and (.fallback.names | length) == 0' "$report" || {
    cat -- "$report"
    cat -- "$recording"/replay*.log 2>/dev/null || true
    exit 1
}

start_server native 4128 "$candidate"
verify_snapshot native 8
cmp -- "$recording/original.json" "$recording/native.json"
cmp -- "$recording/original.etag" "$recording/native.etag"
verify_pull_request_rows native
[[ ! -s $recording/native.journal ]]
stop_server
start_server native-only 4128 env -u SCARLETT_PARITY_COLD_SESSIONS \
    PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes "$candidate"
verify_snapshot native-only 8
cmp -- "$recording/original.json" "$recording/native-only.json"
cmp -- "$recording/original.etag" "$recording/native-only.etag"
verify_pull_request_rows native-only
verify_native_only_case rows-empty-project \
    /web/factory/projects/a1000000-0000-4000-8000-000000000003/session-rows 200
verify_native_only_case rows-default-no-query "$cold" 200
verify_native_only_case rows-unknown-project-beats-invalid-query \
    /web/factory/projects/a1000000-0000-4000-8000-0000000000ff/session-rows?sort=bogus 404
verify_native_only_case rows-invalid-sort "$cold?sort=bogus" 400
[[ ! -s $recording/native-only.journal ]]
stop_server

unset GITLAB_ACCESS_TOKEN
export SCARLETT_PARITY_SOURCE_CONTROL=github
start_server original-github 4127 env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$app" run dev
verify_snapshot original-github 7
stop_server
start_server native-github 4128 "$candidate"
verify_snapshot native-github 7
cmp -- "$recording/original-github.json" "$recording/native-github.json"
cmp -- "$recording/original-github.etag" "$recording/native-github.etag"
[[ ! -s $recording/native-github.journal ]]
stop_server

unset SCARLETT_PARITY_COLD_SESSIONS
start_server default 4128 "$candidate"
curl -fsS --max-time 10 "$base$cold" | cmp -- "$recording/original-github.json" -
[[ ! -s $recording/default.journal ]]
stop_server
printf 'Session snapshot bytes, validators, limits, and cold opt-in matched.\n'
