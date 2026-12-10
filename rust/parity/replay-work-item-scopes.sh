#!/usr/bin/env bash
# Start with the project storage fixtures loaded in the disposable network namespace.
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
expected_db=postgres://factory:factory@127.0.0.1:${PGPORT:-54339}/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The scoped-card replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the scoped-card replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "${TMPDIR:-/tmp}/work-item-scopes-replay.XXXXXX")
printf 'Scoped card recording: %s\n' "$recording"
export TZ=UTC
path=/web/factory/projects/a1000000-0000-4000-8000-000000000001/work-items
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

verify_snapshot() {
    local label=$1 prefix=$recording/$1 uri="$path?started=false&limit=2" tag status kind key ids
    local source=source=scoped-origin-11 workid=workItemId=72000000-0000-4000-8000-000000000004
    curl -fsS --max-time 10 -D "$prefix.headers" "$base$uri" >"$prefix.json"
    jq -e '.total == 53 and [.workItems[].id] == [
        "72100000-0000-4000-8000-000000000002", "72100000-0000-4000-8000-000000000001"
    ] and all(.workItems[]; has("version") | not)' "$prefix.json"
    tag=$(awk 'tolower($1) == "etag:" { sub(/\r$/, "", $2); print $2 }' "$prefix.headers")
    [[ $tag == 'W/"'*.*'"' ]]
    printf '%s\n' "$tag" >"$prefix.etag"
    : >"$prefix.cached"
    status=$(curl -fsS --max-time 10 -w '%{http_code}' -o "$prefix.cached" \
        -H "If-None-Match: \"missing\", ${tag#W/}" "$base$uri")
    [[ $status == 304 && ! -s $prefix.cached ]]
    curl -fsS --compressed --max-time 10 -H 'Accept-Encoding: gzip' -D "$prefix.gzip" "$base$uri" | cmp -- "$prefix.json" -
    grep -qi '^content-encoding: gzip' "$prefix.gzip"
    if [[ $label == native ]]; then
        cmp -- "$recording/original.json" "$prefix.json"
        cmp -- "$recording/original.etag" "$prefix.etag"
    fi
    for kind in "$source" "$workid"; do
        printf -v ids '%s&' "$kind" "$kind" "$kind" "$kind" "$kind" "$kind" "$kind" "$kind" "$kind" "$kind"
        ids=$ids$ids$ids$ids$ids$ids$ids$ids$ids$ids
        curl -fsS --max-time 10 "$base$path?${ids%&}" | jq -e '.workItems | length == 1'
        key=invalid_source
        [[ $kind != workItemId=* ]] || key=invalid_work_item_id
        status=$(curl -sS --max-time 10 -o "$prefix.invalid" -w '%{http_code}' "$base$path?$ids$kind")
        [[ $status == 400 ]]
        jq -e --arg error "$key" '. == {error:$error}' "$prefix.invalid"
    done
    printf -v key '%*s' 200 ''
    key=${key// /%F0%9F%8C%B1}
    curl -fsS --max-time 10 "$base$path?started=false&q=$key" | jq -e '. == {workItems:[],total:0}'
    status=$(curl -sS --max-time 10 -o "$prefix.invalid" -w '%{http_code}' "$base$path?started=false&q=${key}x")
    [[ $status == 400 ]]
    jq -e '. == {error:"invalid_search"}' "$prefix.invalid"
    printf -v key '%*s' 512 ''
    key=${key// /%F0%9F%8C%B1}
    curl -fsS --max-time 10 "$base$path?source=$key" | jq -e '. == {workItems:[]}'
    status=$(curl -sS --max-time 10 -o "$prefix.invalid" -w '%{http_code}' "$base$path?source=${key}x")
    [[ $status == 400 ]]
    jq -e '. == {error:"invalid_source"}' "$prefix.invalid"
}

verify_session_cards() {
    local label=$1 prefix=$recording/$1.sessions
    local uri=${path/000000000001/000000000031} tag status query value ids
    for query in 'sessionId=target%2Fsession' 'sessionId=merge-request' 'sessionId=other+author' \
        'sessionId=merge-request&sessionId=missing&sessionId=target%2Fsession&sessionId=merge-request&since=1' \
        'scope=sessions&scope=invalid&since=123'; do
        case "$query" in
            'sessionId=target%2Fsession') ids='[8,7,5,3,2,1]' ;;
            'sessionId=merge-request') ids='[12,11]' ;;
            'sessionId=other+author') ids='[9,5]' ;;
            'sessionId=merge-request&'*) ids='[12,11,8,7,5,3,2,1]' ;;
            *) ids='[16,14,12,11,9,8,7,5,3,2,1]' ;;
        esac
        curl -fsS --max-time 10 -D "$prefix.headers" "$base$uri?$query" >"$prefix.json"
        jq -e --argjson ids "$ids" 'keys == ["workItems"] and
            [.workItems[].id | split("-") | last | tonumber] == $ids and
            all(.workItems[]; has("version") | not)' "$prefix.json"
    done
    tag=$(awk 'tolower($1) == "etag:" { sub(/\r$/, "", $2); print $2 }' "$prefix.headers")
    [[ $tag == 'W/"'*.*'"' ]]
    printf '%s\n' "$tag" >"$prefix.etag"
    : >"$prefix.cached"
    status=$(curl -fsS --max-time 10 -w '%{http_code}' -o "$prefix.cached" \
        -H "If-None-Match: ${tag#W/}" "$base$uri?scope=sessions")
    [[ $status == 304 && ! -s $prefix.cached ]]
    curl -fsS --compressed --max-time 10 -H 'Accept-Encoding: gzip' -D "$prefix.gzip" "$base$uri?scope=sessions" |
        cmp -- "$prefix.json" -
    grep -qi '^content-encoding: gzip' "$prefix.gzip"
    if [[ $label == native ]]; then
        cmp -- "$recording/original.sessions.json" "$prefix.json"
        cmp -- "$recording/original.sessions.etag" "$prefix.etag"
    fi
    printf -v value '%*s' 512 ''
    value=${value// /%F0%9F%8C%B1}
    curl -fsS --max-time 10 "$base$uri?sessionId=$value" | jq -e '. == {workItems:[]}'
    status=$(curl -sS --max-time 10 -o "$prefix.invalid" -w '%{http_code}' "$base$uri?sessionId=${value}x")
    [[ $status == 400 ]]
    jq -e '. == {error:"invalid_session_id"}' "$prefix.invalid"
    printf -v value 'sessionId=target%%2Fsession&%.0s' {1..101}
    curl -fsS --max-time 10 "$base$uri?${value%&}" |
        jq -e '[.workItems[].id | split("-") | last | tonumber] == [8,7,5,3,2,1]'
}

verify_uncached_board() {
    local label=$1 prefix=$recording/$1.whole
    local uri=${path/000000000001/000000000031} tag next status
    local tag_shape='^W/"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\.RBNvo1WzZ4oRRq0W9-hknpT7T8If536DEMBg9hyq_4o"$'
    curl -fsS --max-time 10 -D "$prefix.headers" "$base$uri" >"$prefix.json"
    jq -e 'keys == ["workItems"] and all(.workItems[]; has("version") | not) and
        [.workItems[].id | split("-") | last | tonumber] == [range(16;0;-1)]' "$prefix.json"
    tag=$(awk 'tolower($1) == "etag:" { sub(/\r$/, "", $2); print $2 }' "$prefix.headers")
    [[ $tag =~ $tag_shape ]]
    status=$(curl -fsS --max-time 10 -w '%{http_code}' -o "$prefix.next.json" -D "$prefix.next.headers" \
        -H "If-None-Match: $tag" "$base$uri?since=1")
    [[ $status == 200 ]]
    next=$(awk 'tolower($1) == "etag:" { sub(/\r$/, "", $2); print $2 }' "$prefix.next.headers")
    [[ $next =~ $tag_shape && $next != "$tag" ]]
    cmp -- "$prefix.json" "$prefix.next.json"
    curl -fsS --compressed --max-time 10 -H 'Accept-Encoding: gzip' -D "$prefix.gzip" "$base$uri" |
        cmp -- "$prefix.json" -
    grep -qi '^content-encoding: gzip' "$prefix.gzip"
    : >"$prefix.cached"
    status=$(curl -fsS --max-time 10 -w '%{http_code}' -o "$prefix.cached" -H 'If-None-Match: *' "$base$uri")
    [[ $status == 304 && ! -s $prefix.cached ]]
    if [[ $label == native ]]; then
        cmp -- "$recording/original.whole.json" "$prefix.json"
    fi
}

verify_activity() {
    local label=$1 prefix=$recording/$1.activity
    local activity=${path/000000000001/000000000041}/activity?since=2026-03-01T00:00:00Z
    local tag status
    curl -fsS --max-time 10 -D "$prefix.headers" "$base$activity" >"$prefix.json"
    jq -e '.total == 10 and (.createdAt | length) == 10 and .doneAt == [
        "2026-03-10T08:30:00.000Z", "2026-03-09T11:00:00.000Z",
        "2026-03-09T10:30:00.000Z", "2026-03-12T10:00:00.250Z",
        "2026-03-11T09:00:00.000Z", "2026-03-12T10:00:00.000Z"
    ]' "$prefix.json"
    tag=$(awk 'tolower($1) == "etag:" { sub(/\r$/, "", $2); print $2 }' "$prefix.headers")
    [[ $tag == 'W/"'*'"' ]]
    printf '%s\n' "$tag" >"$prefix.etag"
    grep -qi '^cache-control: private, no-cache' "$prefix.headers"
    : >"$prefix.cached"
    status=$(curl -fsS --max-time 10 -o "$prefix.cached" -w '%{http_code}' \
        -H "If-None-Match: \"different\", ${tag#W/}" "$base$activity")
    [[ $status == 304 && ! -s $prefix.cached ]]
    curl -fsS --max-time 10 --compressed -H 'Accept-Encoding: gzip' -D "$prefix.gzip" "$base$activity" |
        cmp -- "$prefix.json" -
    if [[ $label == native ]]; then
        cmp -- "$recording/original.activity.json" "$prefix.json"
        cmp -- "$recording/original.activity.etag" "$prefix.etag"
        cmp <(grep -i '^content-encoding:' "$recording/original.activity.gzip" | tr '[:upper:]' '[:lower:]') \
            <(grep -i '^content-encoding:' "$prefix.gzip" | tr '[:upper:]' '[:lower:]')
    fi
}

verify_filter_options() {
    local label=$1 prefix=$recording/$1.filters
    local uri=${path/000000000001/000000000042}/filter-options tag status
    curl -fsS --max-time 10 -D "$prefix.headers" "$base$uri" >"$prefix.json"
    jq -e '
        .actorIds == ["same-actor","😀","\uE000"] and
        (.labels | index("Café")) != null and
        (.labels | index("Cafe\u0301")) != null and
        (.labels | index("not-the-attached-label")) == null and
        ([.people[] | select(.id == "github:alice") | .name] == ["aLiCe"]) and
        ([.people[] | select(.name == "Sam") | .source] == ["gitlab","linear"]) and
        ([.people[] | select(.id == "gitlab:élodie") | .name] == ["Élodie"]) and
        (.people | all(.name | startswith("not-") | not))
    ' "$prefix.json"
    curl -fsS --max-time 10 "$base${path/000000000001/000000000004}/filter-options" |
        jq -e '. == {labels:[],people:[],actorIds:[]}'
    tag=$(awk 'tolower($1) == "etag:" { sub(/\r$/, "", $2); print $2 }' "$prefix.headers")
    [[ $tag == 'W/"'*'"' ]]
    printf '%s\n' "$tag" >"$prefix.etag"
    grep -qi '^cache-control: private, no-cache' "$prefix.headers"
    : >"$prefix.cached"
    status=$(curl -fsS --max-time 10 -o "$prefix.cached" -w '%{http_code}' \
        -H "If-None-Match: \"different\", ${tag#W/}" "$base$uri")
    [[ $status == 304 && ! -s $prefix.cached ]]
    curl -fsS --max-time 10 --compressed -H 'Accept-Encoding: gzip' -D "$prefix.gzip" "$base$uri" |
        cmp -- "$prefix.json" -
    grep -qi '^content-encoding: gzip' "$prefix.gzip"
    if [[ $label == native ]]; then
        cmp -- "$recording/original.filters.json" "$prefix.json"
        cmp -- "$recording/original.filters.etag" "$prefix.etag"
    fi
}

source "$source_dir/work-item-cursor-checks.sh"

# Retired Review placements: redundant ones read as Work (`pr-review` for `review`), kept ones stay
# on Review and turn off cursors (base.js:1445); finished-split legacy rows are never listed.
verify_legacy_review() {
    local label=$1 prefix=$recording/$1.review project tag status
    local uri=$base/web/factory/projects/a1000000-0000-4000-8000-0000000000
    curl -fsS --max-time 10 "${uri}51/work-items" >"$prefix.51.json"
    jq -e 'keys == ["workItems"] and
        [.workItems[].id | split("-") | last] == ["000000051004","000000051003","000000051002","000000051001"] and
        [.workItems[].board] == ["work","work","work","work"] and
        [.workItems[].stages] == [["pr-review"],["canceled"],["pr-review","intake"],["done"]] and
        [.workItems[].stageHistory | map(.stage)] == [["review"],[],[],["pr-review","done"]] and
        .workItems[0].workItem.sources[0].externalId == "issue:dept:foreign-scope-51" and
        all(.workItems[]; .title | startswith("Legacy review card"))' "$prefix.51.json"
    curl -fsS --max-time 10 "${uri}52/work-items" >"$prefix.52.json"
    jq -e 'keys == ["cursor","workItems"] and [.workItems[].board] == ["work","work"] and
        [.workItems[].stages] == [["intake"],["done"]] and
        .workItems[1].stageHistory[0].stage == "pr-review"' "$prefix.52.json"
    jq 'del(.cursor)' "$prefix.52.json" >"$prefix.52.cards.json"
    for project in 53 54; do
        curl -fsS --max-time 10 -D "$prefix.$project.headers" "${uri}$project/work-items" >"$prefix.$project.json"
        curl -fsS --max-time 10 "${uri}$project/work-items?since=1" | cmp -- "$prefix.$project.json" -
        tag=$(board_header "$prefix.$project.headers" etag)
        [[ $tag == 'W/"'*.*'"' ]]
        : >"$prefix.cached"
        status=$(curl -fsS --max-time 10 -w '%{http_code}' -o "$prefix.cached" -H "If-None-Match: ${tag#W/}" \
            "${uri}$project/work-items?since=$(date +%s%3N)")
        [[ $status == 304 && ! -s $prefix.cached ]]
    done
    jq -e 'keys == ["workItems"] and [.workItems[].board] == ["work","work","review"] and
        [.workItems[].stages] == [["intake"],["pr-review"],["review"]] and
        [.workItems[].stageHistory | map(.stage)] == [[],["pr-review"],["review"]]' "$prefix.53.json"
    jq -e 'keys == ["workItems"] and [.workItems[].board] == ["review"]' "$prefix.54.json"
    if [[ $label == native ]]; then
        for project in 51 52.cards 53 54; do
            cmp -- "$recording/original.review.$project.json" "$prefix.$project.json"
        done
    fi
}

seed_versioned_board() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/work-item-cursor-fixtures.sh"; work_item_cursor_fixtures_sql)
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/work-item-legacy-review-fixtures.sh"; work_item_legacy_review_fixtures_sql)
}

psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/work-item-scopes-fixtures.sh"; work_item_scopes_fixtures_sql)
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/work-item-session-fixtures.sh"; work_item_session_fixtures_sql)
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/work-item-activity-fixtures.sh"; work_item_activity_fixtures_sql)
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/work-item-filter-options-fixtures.sh"; work_item_filter_options_fixtures_sql)
seed_versioned_board
start_server original 4127 env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
activity_list=${path/000000000001/000000000041}
curl -fsS --max-time 10 "$base${activity_list%/work-items}/boards" >/dev/null
verify_activity original
verify_filter_options original
verify_snapshot original
verify_session_cards original
verify_uncached_board original
verify_versioned_board original
verify_legacy_review original
stop_server
seed_versioned_board

cat -- "$source_dir/work-item-read-inputs.jsonl" "$source_dir/work-item-scopes-inputs.jsonl" \
    "$source_dir/work-item-sessions-inputs.jsonl" "$source_dir/work-item-cursor-inputs.jsonl" \
    "$source_dir/work-item-activity-inputs.jsonl" "$source_dir/work-item-filter-options-inputs.jsonl" \
    "$source_dir/work-item-legacy-review-inputs.jsonl" >"$recording/inputs.jsonl"
"$recorder" app record "$recording" --name work-item-scopes --http --no-traps \
    --inputs "$recording/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$recording"
report=$recording/replay.json
"$recorder" app replay "$recording" --build "$candidate" --json > "$report" || {
    cat -- "$report"
    exit 1
}
jq -e '.passed == 118 and .total == 118 and .fallback.names == []' "$report" || {
    cat -- "$report"
    exit 1
}

seed_versioned_board
start_server native 4128 "$candidate"
verify_activity native
verify_filter_options native
verify_snapshot native
verify_session_cards native
verify_uncached_board native
verify_versioned_board native
verify_legacy_review native
[[ ! -s $recording/native.journal ]]
stop_server
seed_versioned_board
printf 'Card responses, scoped and cursor boundaries, and validators matched.\n'
