# Loaded by replay-work-item-scopes.sh after its lab guard and server setup.
board_header() {
    awk -v name="$2:" 'tolower($1) == name { sub(/\r$/, ""); sub(/^[^:]*:[[:space:]]*/, ""); print }' "$1"
}

wire_check() {
    local stamp hash byte i count=0 sum=0
    local -a stamps
    mapfile -t stamps < <(jq -er '.workItems[] | .id + ":" +
        (if .changedAt then
            ((.changedAt[:19] + "Z" | fromdateiso8601) * 1000 + (.changedAt[20:23] | tonumber) | tostring)
         else "" end)' "$1")
    for stamp in "${stamps[@]}"; do
        hash=2166136261
        for ((i=0; i<${#stamp}; i++)); do
            printf -v byte '%d' "'${stamp:i:1}"
            hash=$(( ((hash ^ byte) * 16777619) & 0xffffffff ))
        done
        sum=$(( (sum + hash) & 0xffffffff ))
        count=$((count + 1))
    done
    printf '%d.%d\n' "$count" "$sum"
}

verify_versioned_board() {
    local label=$1 prefix=$recording/$1.versioned
    local project=a1000000-0000-4000-8000-000000000032
    local uri=$base/web/factory/projects/$project/work-items
    local card=72300000-0000-4000-8000-00000000000 cursor next tag next_tag hash status check stamp changed_at
    local boundary=1769904005000 request

    curl -fsS --max-time 10 -D "$prefix.parallel.headers" "$uri" >"$prefix.parallel.json" &
    request=$!
    curl -fsS --max-time 10 -D "$prefix.headers" "$uri" >"$prefix.initial.json"
    curl -fsS --max-time 10 "$uri?since=invalid&since=1" >"$prefix.invalid.json"
    wait "$request"
    cmp -- "$prefix.initial.json" "$prefix.parallel.json"
    cmp -- "$prefix.initial.json" "$prefix.invalid.json"
    cursor=$(jq -er '.cursor | select(test("^[0-9]{13}$"))' "$prefix.initial.json")
    jq -e 'keys == ["cursor","workItems"] and all(.workItems[]; has("version") | not) and
        [.workItems[].id | split("-") | last | tonumber] == [5,4,3,2,1]' "$prefix.initial.json"
    check=$(wire_check "$prefix.initial.json")
    tag=$(board_header "$prefix.headers" etag)
    hash=$(printf '{"cursor":"%s"}' "$cursor" | openssl dgst -sha256 -binary | base64 -w0 | tr '/+' '_-' | tr -d '=')
    [[ $tag == 'W/"'*.$hash'"' && $tag == "$(board_header "$prefix.parallel.headers" etag)" ]]
    [[ $(board_header "$prefix.headers" cache-control) == 'private, no-cache' ]]
    : >"$prefix.cached"
    status=$(curl -fsS --max-time 10 -w '%{http_code}' -D "$prefix.cached.headers" -o "$prefix.cached" \
        -H "If-None-Match: \"other\", ${tag#W/}" "$uri")
    [[ $status == 304 && ! -s $prefix.cached && $(board_header "$prefix.cached.headers" etag) == "$tag" ]]
    curl -fsS --compressed --max-time 10 -H 'Accept-Encoding: gzip' -D "$prefix.gzip.headers" "$uri" |
        cmp -- "$prefix.initial.json" -
    [[ $(board_header "$prefix.gzip.headers" content-encoding) == gzip ]]

    curl -fsS --max-time 10 -D "$prefix.equal.headers" -H 'If-None-Match: *' "$uri?since=$cursor" |
        jq -e --arg cursor "$cursor" --arg check "$check" '. == {workItems:[],removedIds:[],check:$check,cursor:$cursor}'
    [[ $(board_header "$prefix.equal.headers" cache-control) == no-store && -z $(board_header "$prefix.equal.headers" etag) ]]
    curl -fsS --max-time 10 "$uri?since=999999999999999" |
        jq -e --arg check "$check" '.workItems == [] and .removedIds == [] and .check == $check'
    curl -fsS --max-time 10 "$uri?since=9999999999999999" | cmp -- "$prefix.initial.json" -
    curl -fsS --max-time 10 "$uri?since=$boundary" |
        jq -e --arg check "$check" '.workItems == [] and .removedIds == [] and .check == $check'
    curl -fsS --max-time 10 "$uri?since=$((boundary-1))" >"$prefix.old.json"
    jq -e --arg live "${card}1" --arg gone "${card}7" --arg check "$check" \
        '[.workItems[].id] == [$live] and .removedIds == [$gone] and .check == $check' "$prefix.old.json"

    # An unstamped row must not leak into a warm snapshot, even after an unrelated write bumps
    # its version. Actual changed and deleted rows overlap the preceding cursor by two seconds.
    stamp=$((cursor-2000))
    changed_at=$(date -u -d "@$((stamp/1000)).$(printf '%03d' "$((stamp%1000))")" +%Y-%m-%dT%H:%M:%S.%3NZ)
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -v project="$project" -v stamp="$stamp" <<'SQL'
BEGIN;
SET LOCAL TIME ZONE 'UTC';
UPDATE factory_work_items SET title = 'Unstamped and not yet visible'
WHERE org_id='local' AND factory_project_id=:'project' AND id='71300000-0000-4000-8000-000000000001';
UPDATE factory_work_items SET title = 'Changed after first read'
WHERE org_id='local' AND factory_project_id=:'project' AND id='71300000-0000-4000-8000-000000000002';
UPDATE factory_board_items SET changed_at=to_timestamp(:stamp::double precision/1000), revision=revision+1
WHERE org_id='local' AND factory_project_id=:'project' AND id='72300000-0000-4000-8000-000000000002';
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('71300000-0000-4000-8000-000000000006', 'local', :'project', 'Added after first read', '2026-02-01', '2026-02-01');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, created_by, created_at, updated_at, changed_at)
VALUES ('72300000-0000-4000-8000-000000000006', 'local', :'project', '71300000-0000-4000-8000-000000000006',
  'work', '["intake"]', '[]', '{}', 'local', '2026-02-01', '2026-02-01', to_timestamp(:stamp::double precision/1000));
INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id, deleted_at)
SELECT id, org_id, factory_project_id, to_timestamp((:stamp + ord)::double precision/1000)
FROM factory_board_items JOIN (VALUES ('72300000-0000-4000-8000-000000000004'::uuid, 0),
  ('72300000-0000-4000-8000-000000000005'::uuid, 1)) deleted(card_id, ord) ON id=card_id
WHERE org_id='local' AND factory_project_id=:'project';
DELETE FROM factory_board_items WHERE org_id='local' AND factory_project_id=:'project' AND id IN
  ('72300000-0000-4000-8000-000000000004','72300000-0000-4000-8000-000000000005');
UPDATE factory_board_versions SET version='cursor-next' WHERE org_id='local' AND factory_project_id=:'project';
COMMIT;
SQL
    curl -fsS --compressed --max-time 10 -H 'Accept-Encoding: gzip' -H "If-None-Match: $tag" \
        -D "$prefix.delta.headers" "$uri?since=$cursor" >"$prefix.delta.json"
    [[ $(board_header "$prefix.delta.headers" cache-control) == no-store &&
        $(board_header "$prefix.delta.headers" content-encoding) == gzip && -z $(board_header "$prefix.delta.headers" etag) ]]
    curl -fsS --max-time 10 -H "If-None-Match: $tag" -D "$prefix.updated.headers" "$uri" >"$prefix.updated.json"
    next=$(jq -er '.cursor' "$prefix.updated.json")
    next_tag=$(board_header "$prefix.updated.headers" etag)
    [[ $next -gt $cursor && $next_tag != "$tag" ]]
    check=$(wire_check "$prefix.updated.json")
    jq -e --arg cursor "$next" --arg check "$check" --arg time "$changed_at" --arg card "$card" '
        keys == ["check","cursor","removedIds","workItems"] and .cursor == $cursor and .check == $check and
        .removedIds == [($card+"4"),($card+"5")] and [.workItems[].id] == [($card+"6"),($card+"2")] and
        [.workItems[].title] == ["Added after first read","Changed after first read"] and
        all(.workItems[]; .changedAt == $time and (has("version") | not))' "$prefix.delta.json"
    jq -e '[.workItems[].id | split("-") | last | tonumber] == [6,3,2,1] and
        .workItems[-1].title == "Cursor fixture 1"' "$prefix.updated.json"
    curl -fsS --max-time 10 "$uri?since=0$next" |
        jq -e --slurpfile delta "$prefix.delta.json" '. == $delta[0]'
    curl -fsS --max-time 10 "$uri?since=$next" |
        jq -e --arg check "$check" '.workItems == [] and .removedIds == [] and .check == $check'
    curl -fsS --max-time 10 -D "$prefix.scoped.headers" "$uri?scope=sessions&since=$cursor" |
        jq -e --arg card "${card}3" 'keys == ["workItems"] and [.workItems[].id] == [$card]'
    [[ $(board_header "$prefix.scoped.headers" cache-control) == 'private, no-cache' &&
        -n $(board_header "$prefix.scoped.headers" etag) ]]
    curl -fsS --max-time 10 "$uri?workItemId=${card}1" |
        jq -e '.workItems | length == 1 and .[0].title == "Cursor fixture 1" and (.[0].version | length == 43)'

    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -v project="$project" <<'SQL'
UPDATE factory_board_versions SET version='' WHERE org_id='local' AND factory_project_id=:'project';
SQL
    curl -fsS --max-time 10 "$uri?since=$next" |
        jq -e 'keys == ["workItems"] and .workItems[-1].title == "Unstamped and not yet visible"'
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -v project="$project" <<'SQL'
UPDATE factory_board_versions SET version='cursor-next' WHERE org_id='local' AND factory_project_id=:'project';
SQL
    curl -fsS --max-time 10 -H "If-None-Match: $next_tag" "$uri" |
        jq -e --arg prev "$next" '.cursor != $prev and .workItems[-1].title == "Unstamped and not yet visible"'
    for request in initial old; do
        jq -c 'del(.cursor)' "$prefix.$request.json" >"$prefix.$request.static"
        if [[ $label == native ]]; then
            cmp -- "$recording/original.versioned.$request.static" "$prefix.$request.static"
        fi
    done
}
