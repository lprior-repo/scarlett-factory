#!/usr/bin/env bash
# Compare the pinned Factory server with the native-only candidate in the disposable lab.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 2)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Usage in the disposable lab: %s <lab-repo> <candidate-bin>\n' "$0" >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use an isolated loopback namespace.\n' >&2; exit 2; }
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
root=$(mktemp -d "${TMPDIR:-/tmp}/work-item-delete-replay.XXXXXX")
printf 'Work-item DELETE replay artifacts: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
url=http://127.0.0.1:43764
project=a1000000-0000-4000-8000-000000000001
other=a1000000-0000-4000-8000-000000000002
cards=d6000000-0000-4000-8000-0000000000
works=d5000000-0000-4000-8000-0000000000
pid= feed_pid=
cd "$lab"
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() {
    if [[ -n $feed_pid ]]; then
        kill "$feed_pid" 2>/dev/null || true
        wait "$feed_pid" 2>/dev/null || true
        feed_pid=
    fi
    if [[ -n $pid ]]; then
        kill -TERM -- "-$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        pid=
    fi
}
remove_trigger() {
    sql <<'SQL'
DROP TRIGGER IF EXISTS parity_reject_child_detach ON factory_board_items;
DROP FUNCTION IF EXISTS parity_reject_child_detach();
SQL
}
cleanup() { stop; remove_trigger >/dev/null 2>&1 || true; }
trap cleanup EXIT
start() {
    if [[ $1 == original ]]; then
        setsid env PORT=43764 HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev >"$root/$1.log" 2>&1 &
    else
        setsid env PORT=43764 SCARLETT_PARITY_NATIVE_ONLY=yes PATH=/nonexistent "$candidate" >"$root/$1.log" 2>&1 &
    fi
    pid=$!
    for ((i = 0; i < 150; i++)); do
        if curl -fsS --max-time 1 "$url/health" >/dev/null 2>&1; then return; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .2
    done
    cat "$root/$1.log" >&2
    return 1
}
request() {
    local label=$1 method=$2 target=$3 status=$4 code
    code=$(curl -sS --max-time 5 -X "$method" --user-agent "scarlett-delete-replay/$label" \
        -H 'Accept: application/json' -o "$root/$mode.$label.json" -w '%{http_code}' "$url$target")
    printf '%s\n' "$code" > "$root/$mode.$label.status"
    if [[ $code != "$status" ]]; then
        printf '%s %s: expected HTTP %s, got %s\n' "$mode" "$label" "$status" "$code" >&2
        cat "$root/$mode.$label.json" "$root/$mode.log" >&2
        return 1
    fi
}
absent() {
    request "$1" DELETE "/web/factory/work-items/$2" 404
    jq -e '. == {error:"Work item not found"}' "$root/$mode.$1.json" >/dev/null
}
board_versions() {
    sql -c "SELECT factory_project_id, version FROM factory_board_versions WHERE org_id='local' AND factory_project_id IN ('$project','$other') ORDER BY factory_project_id"
}
database_state() {
    sql <<'SQL'
SELECT jsonb_build_object(
 'cards', (SELECT jsonb_agg(to_jsonb(t) - 'changed_at' - 'updated_at' ORDER BY id) FROM factory_board_items t WHERE id::text LIKE 'd6000000-%'),
 'work', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_work_items t WHERE id::text LIKE 'd5000000-%'),
 'tombstones', (SELECT jsonb_agg(to_jsonb(t) - 'deleted_at' ORDER BY id) FROM factory_board_item_tombstones t WHERE id::text LIKE 'd6000000-%'),
 'locks', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_work_item_split_locks t WHERE id::text LIKE 'd6000000-%'),
 'follows', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_work_item_subscriptions t WHERE id::text LIKE 'd7f00000-%'),
 'sources', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_work_item_sources t WHERE id::text LIKE 'd7f00000-%'),
 'ingress', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_rule_ingress t WHERE id::text LIKE 'd8f00000-%'),
 'evaluations', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_rule_evaluations t WHERE id::text LIKE 'd8f00000-%'),
 'decisions', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_deferred_decisions t WHERE id::text LIKE 'd8f00000-%'),
 'receipts', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_attention_receipts t WHERE id::text LIKE 'd9f00000-%'),
 'audit', (SELECT jsonb_agg(to_jsonb(t) - 'id' - 'occurred_at' ORDER BY targets->0->>'id') FROM audit_events t WHERE action='factory.work_item.deleted' AND targets->0->>'id' LIKE 'd6000000-%')
);
SQL
}
labels=(malformed missing foreign project work-id rollback manual repeated sourced)
for mode in original native; do
    remove_trigger
    sql -f <(. "$source_dir/sql/factory-work-item-delete-fixtures.sh"; factory_work_item_delete_fixtures_sql)
    start "$mode"
    board_path=/web/factory/projects/$project/work-items
    request pre GET "$board_path" 200
    cursor=$(jq -er --arg parent "${cards}11" --arg child "${cards}12" \
        '. | select(any(.workItems[]; .id==$child and .parentBoardItemId==$parent)) | .cursor' "$root/$mode.pre.json")
    database_state > "$root/$mode.before-db.json"
    board_versions > "$root/$mode.versions-before"
    absent malformed invalid-id
    absent missing "${cards}99"
    absent foreign "${cards}13"
    absent project "${cards}14"
    absent work-id "${works}11"
    sql <<'SQL'
CREATE FUNCTION parity_reject_child_detach() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id = 'd6000000-0000-4000-8000-000000000012' THEN
        RAISE EXCEPTION 'fixture forced child detach failure';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER parity_reject_child_detach BEFORE UPDATE ON factory_board_items
  FOR EACH ROW EXECUTE FUNCTION parity_reject_child_detach();
SQL
    request rollback DELETE "/web/factory/work-items/${cards}11" 500
    jq -e '. == {error:"internal_error",message:"fixture forced child detach failure"}' "$root/$mode.rollback.json" >/dev/null
    cmp "$root/$mode.before-db.json" <(database_state)
    cmp "$root/$mode.versions-before" <(board_versions)
    remove_trigger

    curl -sSN --max-time 3 "$url/web/factory/projects/$project/feed-events" >"$root/$mode.sse" 2>"$root/$mode.sse.log" &
    feed_pid=$!
    for ((i = 0; i < 40; i++)); do
        if grep -q '^: ping' "$root/$mode.sse"; then break; fi
        sleep .05
    done
    grep -q '^: ping' "$root/$mode.sse"
    request manual DELETE "/web/factory/work-items/${cards}11" 200
    jq -e '. == {ok:true}' "$root/$mode.manual.json" >/dev/null
    wait "$feed_pid" || true
    feed_pid=
    [[ $(grep -c '^event: feed$' "$root/$mode.sse") == 2 ]]
    absent repeated "${cards}11"
    request delta GET "$board_path?since=$cursor" 200
    jq -e --slurpfile before "$root/$mode.pre.json" --arg parent "${cards}11" --arg child "${cards}12" --arg work "${works}11" '
       . as $delta | ($before[0].workItems[] | select(.id==$child)) as $old |
       ($delta.workItems[] | select(.id==$child)) as $new |
       $delta.removedIds==[$parent] and ($delta.cursor!=null) and $new.parentBoardItemId==null and
       $new.revision==$old.revision and $new.updatedAt>$old.updatedAt and $new.changedAt>$old.changedAt and
       $new.workItem.parentWorkItemId==$work' "$root/$mode.delta.json" >/dev/null
    board_versions > "$root/$mode.versions-after"
    [[ $(join -t '|' "$root/$mode.versions-before" "$root/$mode.versions-after" | awk -F '|' '$2 != $3 {n++} END {print n}') == 2 ]]

    request sourced DELETE "/web/factory/work-items/${cards}01" 200
    jq -e '. == {ok:true}' "$root/$mode.sourced.json" >/dev/null
    database_state > "$root/$mode.db.json"
    jq -e --arg parent "${cards}11" --arg sourced "${cards}01" --arg card_prefix "$cards" --arg work_prefix "$works" '
        ([.cards[].id] == [$card_prefix+"12",$card_prefix+"13",$card_prefix+"14",$card_prefix+"15"]) and
        ([.cards[] | select(.id==$card_prefix+"15" and .parent_board_item_id==null and .revision==4)] | length==1) and
        (all(.work[]; .id!=$work_prefix+"11" and .id!=$work_prefix+"01")) and
        ([.tombstones[].id] == [$sourced,$parent]) and ([.locks[].id] == [$sourced,$parent]) and
        ([.follows[].work_item_id] == [$work_prefix+"11"]) and
        ([.sources[].external_id] == ["issue:Other/Project#9"]) and
        ([.ingress[].identity] == ["shared-identity","foreign-org-identity","foreign-project-identity"]) and
        ([.evaluations[].id[-2:]] == ["13","14","15"]) and ([.receipts[].id[-2:]] == ["03","04","05","06"]) and
        ([.decisions[].idempotency_key] == ["parity-delete-source:attached","parity-delete-source:foreign-org","parity-delete-source:foreign-project"]) and
        ([.audit[].targets[0].id] == [$sourced,$parent])' "$root/$mode.db.json" >/dev/null
    stop
done
for label in "${labels[@]}"; do
    cmp "$root/original.$label.status" "$root/native.$label.status"
    cmp "$root/original.$label.json" "$root/native.$label.json"
done
cmp "$root/original.db.json" "$root/native.db.json"
printf 'Matched %s DELETE responses; rollback, split rows, source decisions, audit, board cursors, and SSE passed.\n' "${#labels[@]}"
