#!/usr/bin/env bash
# Run only with a warmed, disposable Factory database and unshared loopback.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 4)); then
    printf 'usage: %s <lab-repo> <native-rust-anything-bin> <candidate-bin> <factory-feed-checks-bin>\n' "$0" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run only against the explicitly opted-in disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use an isolated loopback namespace.\n' >&2; exit 2; }
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
feed_checks=$(realpath -e -- "$4")
root=$(mktemp -d "${TMPDIR:-/tmp}/work-item-patch-replay.XXXXXX")
printf 'Work-item PATCH replay artifacts: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
project=a1000000-0000-4000-8000-000000000001
manual=72000000-0000-4000-8000-000000000011
sourced=72000000-0000-4000-8000-000000000012
assignment_prefix=72000000-0000-4000-8000-00000000002
port=43763
pid=
lock_fd=
lock_pid=
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
[[ $(sql -c "SELECT count(*) FROM factory_projects WHERE id = '$project' AND org_id = 'local'") == 1 ]]
stop() {
    if [[ -n $pid ]]; then
        kill -TERM -- "-$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        kill -KILL -- "-$pid" 2>/dev/null || true
        pid=
    fi
}
release_lock() {
    if [[ -n $lock_fd ]]; then
        printf '\\q\n' >&"$lock_fd" 2>/dev/null || true
        exec {lock_fd}>&-
        lock_fd=
    fi
    if [[ -n $lock_pid ]]; then
        wait "$lock_pid"
        lock_pid=
    fi
}
cleanup() {
    release_lock || true
    stop
    sql <<'SQL' >/dev/null 2>&1 || true
DROP TRIGGER IF EXISTS parity_reject_board_patch ON factory_board_items;
DROP FUNCTION IF EXISTS parity_reject_board_patch();
SQL
}
trap cleanup EXIT
start() {
    if [[ $1 == original ]]; then
        setsid env PORT=$port HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev > "$root/$1.log" 2>&1 &
    else
        setsid env PORT=$port "$native" > "$root/$1.log" 2>&1 &
    fi
    pid=$!
    for ((i = 0; i < 150; i++)); do
        if curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then return; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .2
    done
    cat "$root/$1.log" >&2
    return 1
}

native=$root/run-without-node
printf '#!/bin/bash\ncd %q\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$lab" "$candidate" > "$native"
chmod +x "$native"
fixtures=$source_dir/factory-work-item-patch-fixtures.sql
refusals=$source_dir/factory-work-item-patch-refusals.jsonl
cd "$lab"
sql -f "$fixtures"
mkdir "$root/recording"
"$recorder" app record "$root/recording" --name factory-work-item-patch-refusals --http --no-traps \
    --inputs "$refusals" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/refusals.json" || {
    jq '{passed,total,fallback,groups}' "$root/refusals.json"
    exit 1
}
jq -e --argjson count "$(wc -l < "$refusals")" \
    '.total == $count and .passed == .total and .fallback.names == []' "$root/refusals.json"

sql <<'SQL'
CREATE FUNCTION parity_reject_board_patch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id IN ('72000000-0000-4000-8000-000000000011', '72000000-0000-4000-8000-000000000025',
                  '72000000-0000-4000-8000-000000000081') AND NEW.metadata::jsonb @> '{"reject":true}' THEN
        RAISE EXCEPTION 'parity board write failed after split-row updates';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER parity_reject_board_patch BEFORE UPDATE ON factory_board_items
    FOR EACH ROW EXECUTE FUNCTION parity_reject_board_patch();
SQL

patch() {
    local mode=$1 label=$2 card=$3 body=$4 expected=$5 actual
    actual=$(curl -sS --max-time 10 -X PATCH -H "Origin: http://127.0.0.1:$port" \
        --user-agent "scarlett-patch-replay/$label" \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data-binary "$body" -o "$root/$mode.$label.body" -w '%{http_code}' \
        "http://127.0.0.1:$port/web/factory/work-items/$card")
    printf '%s\n' "$actual" > "$root/$mode.$label.status"
    if [[ " $expected " != *" $actual "* ]]; then
        printf '%s %s: expected HTTP %s, got %s\n' "$mode" "$label" "$expected" "$actual" >&2
        cat "$root/$mode.$label.body" "$root/$mode.log" >&2
        return 1
    fi
}
snapshot() {
    sql <<SQL
SELECT jsonb_build_object(
    'cards', (SELECT jsonb_agg(to_jsonb(b) ORDER BY b.id) FROM factory_board_items b WHERE b.id IN ('$manual', '$sourced')),
    'work', (SELECT jsonb_agg(to_jsonb(w) ORDER BY w.id) FROM factory_work_items w
        WHERE w.id IN ('71000000-0000-4000-8000-000000000011', '71000000-0000-4000-8000-000000000012')),
    'sources', (SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM factory_work_item_sources s
        WHERE s.id = '73000000-0000-4000-8000-000000000011'),
    'audit', (SELECT coalesce(jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY to_jsonb(a)-'id'-'occurred_at'), '[]'::jsonb)
        FROM audit_events a WHERE a.org_id = 'local' AND a.factory_project_id = '$project'
            AND a.action = 'factory.work_item.updated'
            AND (a.targets::jsonb -> 0 ->> 'id') IN ('$manual', '$sourced'))
);
SQL
}

parent_body() { jq -cn --arg parent "$1" '{parentWorkItemId:$parent}'; }

parent_error() {
    jq -e --arg message "$3" '. == {error:"invalid_work_item_relation", message:$message}' "$root/$1.$2.body"
}

check_relations() {
    local mode=$1 parent left right left_status right_status
    snapshot > "$root/$mode.parent-before.json"
    patch "$mode" parent-self "$manual" "$(parent_body "$manual")" 400
    parent_error "$mode" parent-self 'A work item cannot relate to itself.'
    patch "$mode" parent-loop "$manual" "$(parent_body '72000000-0000-4000-8000-00000000001a')" 400
    parent_error "$mode" parent-loop 'The related work item chain contains a cycle.'
    for parent in 72000000-0000-4000-8000-ffffffffffff \
        71000000-0000-4000-8000-000000000012 72000000-0000-4000-8000-00000000001c \
        72000000-0000-4000-8000-00000000001A; do
        patch "$mode" parent-scope "$manual" "$(parent_body "$parent")" 400
        parent_error "$mode" parent-scope 'Related work item not found in this project.'
    done
    snapshot > "$root/$mode.parent-refused.json"
    cmp "$root/$mode.parent-before.json" "$root/$mode.parent-refused.json"

    patch "$mode" parent-set "$manual" "$(parent_body "$sourced")" 200
    jq -e --arg parent "$sourced" '.workItem.parentWorkItemId == $parent' "$root/$mode.parent-set.body"
    snapshot > "$root/$mode.parent-set.json"
    patch "$mode" parent-repeat "$manual" "$(parent_body "$sourced")" 200
    cmp "$root/$mode.parent-set.body" "$root/$mode.parent-repeat.body"
    patch "$mode" parent-cycle "$sourced" "$(parent_body "$manual")" 400
    parent_error "$mode" parent-cycle 'This relationship would create a cycle.'
    snapshot > "$root/$mode.parent-repeat.json"
    diff -u <(jq -c 'del(.audit)' "$root/$mode.parent-set.json") <(jq -c 'del(.audit)' "$root/$mode.parent-repeat.json")

    patch "$mode" parent-clear "$manual" '{"parentWorkItemId":null}' 200
    jq -e '.workItem.parentWorkItemId == null' "$root/$mode.parent-clear.body"
    snapshot > "$root/$mode.parent-clear.json"
    patch "$mode" parent-clear-repeat "$manual" '{"parentWorkItemId":null}' 200
    cmp "$root/$mode.parent-clear.body" "$root/$mode.parent-clear-repeat.body"
    snapshot > "$root/$mode.parent-clear-repeat.json"
    diff -u <(jq -c 'del(.audit)' "$root/$mode.parent-clear.json") <(jq -c 'del(.audit)' "$root/$mode.parent-clear-repeat.json")
    patch "$mode" parent-rollback "$manual" \
        "$(jq -cn --arg parent "$sourced" '{parentWorkItemId:$parent,title:"Must roll back",metadata:{reject:true}}')" 500
    snapshot > "$root/$mode.parent-rollback.json"
    cmp "$root/$mode.parent-clear-repeat.json" "$root/$mode.parent-rollback.json"

    patch "$mode" parent-race-left "$manual" "$(parent_body "$sourced")" '200 400' & left=$!
    patch "$mode" parent-race-right "$sourced" "$(parent_body "$manual")" '200 400' & right=$!
    wait "$left"
    wait "$right"
    left_status=$(< "$root/$mode.parent-race-left.status")
    right_status=$(< "$root/$mode.parent-race-right.status")
    if [[ $left_status == 200 ]]; then
        [[ $right_status == 400 ]]
        parent_error "$mode" parent-race-right 'This relationship would create a cycle.'
    else
        [[ $left_status == 400 && $right_status == 200 ]]
        parent_error "$mode" parent-race-left 'This relationship would create a cycle.'
    fi
    snapshot > "$root/$mode.parent-race.json"
    jq -en --arg left "$left_status" --arg manual "$manual" --arg sourced "$sourced" \
        --slurpfile before "$root/$mode.parent-before.json" --slurpfile set "$root/$mode.parent-set.json" \
        --slurpfile same "$root/$mode.parent-repeat.json" --slurpfile clear "$root/$mode.parent-clear-repeat.json" \
        --slurpfile race "$root/$mode.parent-race.json" '
      def audit($label): .audit[] | select(.context.userAgent == ("scarlett-patch-replay/" + $label));
      $before[0] as $i | $set[0] as $s | $same[0] as $n | $clear[0] as $c | $race[0] as $r |
      $s.cards[0].revision == $i.cards[0].revision + 1 and $s.cards[0].parent_board_item_id == $sourced and
      $s.cards[0].changed_at > $i.cards[0].changed_at and $s.cards[1] == $i.cards[1] and
      ($s | audit("parent-set") | .metadata.fields) == ["parentWorkItemId"] and
      ($n.audit | length) == ($s.audit | length) + 1 and
      ($n | audit("parent-repeat") | del(.context.userAgent)) == ($s | audit("parent-set") | del(.context.userAgent)) and
      $c.cards[0].revision == $s.cards[0].revision + 1 and $c.cards[0].parent_board_item_id == null and
      $r.work == $i.work and $r.sources == $i.sources and ($r.audit | length) == ($c.audit | length) + 1 and
      (if $left == "200" then
        $r.cards[0].parent_board_item_id == $sourced and $r.cards[1] == $c.cards[1]
      else
        $r.cards[1].parent_board_item_id == $manual and $r.cards[0] == $c.cards[0]
      end)'
}

card_snapshot() {
    sql <<SQL
SELECT jsonb_build_object('card', to_jsonb(b), 'work', to_jsonb(w),
    'sources', (SELECT coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.role = 'attached', s.created_at, s.id), '[]'::jsonb)
        FROM factory_work_item_sources s WHERE s.org_id = b.org_id AND s.factory_project_id = b.factory_project_id
        AND s.work_item_id = b.work_item_id),
    'audit', (SELECT coalesce(jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY to_jsonb(a)-'id'-'occurred_at'), '[]'::jsonb)
        FROM audit_events a WHERE a.org_id = b.org_id AND a.factory_project_id = b.factory_project_id
        AND a.action = 'factory.work_item.updated' AND a.targets::jsonb -> 0 ->> 'id' = '$1'))
FROM factory_board_items b JOIN factory_work_items w ON w.id::text = b.work_item_id
WHERE b.org_id = 'local' AND b.id = '$1';
SQL
}

# Hold a real PostgreSQL row lock until the app has done its route read and is
# waiting to write. This distinguishes a late conflict from an early rejection.
check_late_assignment() {
    local mode=$1 label=$2 card=$3 external_board=$4 error=$5 blocker request blocked=false i
    local prefix="$root/$mode.$label"
    card_snapshot "$card" > "$prefix.before"
    mkfifo "$prefix.in"
    sql < "$prefix.in" > "$prefix.lock" 2>&1 & lock_pid=$!
    exec {lock_fd}> "$prefix.in"
    printf "BEGIN;\nSELECT pg_backend_pid();\nSELECT id FROM factory_board_items WHERE id='%s' FOR UPDATE;\n" \
        "$card" >&"$lock_fd"
    for ((i=0; i<50; i++)); do
        [[ $(wc -l < "$prefix.lock") -ge 2 ]] && break
        sleep .1
    done
    [[ $(wc -l < "$prefix.lock") -ge 2 ]] || { cat "$prefix.lock" >&2; return 1; }
    read -r blocker < "$prefix.lock"
    [[ $blocker =~ ^[0-9]+$ ]]
    patch "$mode" "$label" "$card" '{"board":"work","stages":["planning"]}' 409 & request=$!
    for ((i=0; i<50; i++)); do
        if [[ $(sql -c "SELECT count(*) FROM pg_stat_activity WHERE $blocker = ANY(pg_blocking_pids(pid))") -gt 0 ]]; then
            blocked=true
            break
        fi
        kill -0 "$request" 2>/dev/null || break
        sleep .1
    done
    [[ $blocked == true ]] || { printf 'Assignment never blocked: %s %s\n' "$mode" "$label" >&2; return 1; }
    printf "UPDATE factory_board_items SET board=NULLIF('%s',''), revision=revision+1 WHERE id='%s';\nCOMMIT;\n" \
        "$external_board" "$card" >&"$lock_fd"
    wait "$request"
    release_lock
    jq -e --arg error "$error" '. == {error:$error}' "$prefix.body"
    card_snapshot "$card" > "$prefix.after"
    diff -u <(jq -S --arg board "$external_board" \
        '.card.board = (if $board == "" then null else $board end) | .card.revision += 1' "$prefix.before") \
        <(jq -S . "$prefix.after")
}

check_assignments() {
    local mode=$1 primary="${assignment_prefix}1" custom="${assignment_prefix}3"
    local race="${assignment_prefix}4" rollback="${assignment_prefix}5" left right a b
    local body='{"board":"work","stages":["planning"]}'
    card_snapshot "$primary" > "$root/$mode.assign.before"
    patch "$mode" assign "$primary" "$body" 200
    card_snapshot "$primary" > "$root/$mode.assign.after"
    jq -e --slurpfile before "$root/$mode.assign.before" --slurpfile wire "$root/$mode.assign.body" '
        $before[0] as $b | $wire[0].workItem as $w |
        ($w.stageHistory[-1].enteredAt) as $stamp |
        .work == $b.work and .card.board == "work" and .card.stages == ["planning"] and
        .card.revision == $b.card.revision + 1 and .card.updated_at > $b.card.updated_at and
        .card.changed_at > $b.card.changed_at and $w.updatedAt == $stamp and
        .card.stage_history == ($b.card.stage_history |
            .[1] += {exitedAt:$stamp,exitedBy:"local"} | .[2] += {exitedAt:$stamp,exitedBy:"local"} |
            . + [{stage:"planning",enteredAt:$stamp,by:"local"}]) and
        $w.stageHistory == .card.stage_history and
        (.audit | length) == 1' "$root/$mode.assign.after"
    jq -e '.audit[0].metadata.fields == ["board","stages"]' "$root/$mode.assign.after"
    patch "$mode" assign-repeat "$primary" '{"board":"not-installed"}' 409
    jq -e '. == {error:"board_already_assigned"}' "$root/$mode.assign-repeat.body"
    card_snapshot "$primary" | cmp "$root/$mode.assign.after" -

    card_snapshot "$custom" > "$root/$mode.assign-custom.before"
    patch "$mode" assign-custom "$custom" '{"board":"assignment-custom","stages":["landing"]}' 200
    card_snapshot "$custom" > "$root/$mode.assign-custom.after"
    jq -e --slurpfile before "$root/$mode.assign-custom.before" '
        .card.board == "assignment-custom" and .card.stages == ["landing"] and
        .card.stage_history == $before[0].card.stage_history and
        .card.revision == $before[0].card.revision + 1 and .work == $before[0].work
    ' "$root/$mode.assign-custom.after"

    patch "$mode" assign-race-left "$race" "$body" '200 409' & left=$!
    patch "$mode" assign-race-right "$race" "$body" '200 409' & right=$!
    wait "$left"
    wait "$right"
    read -r a < "$root/$mode.assign-race-left.status"
    read -r b < "$root/$mode.assign-race-right.status"
    [[ "$a $b" == '200 409' || "$a $b" == '409 200' ]]
    if [[ $a == 200 ]]; then
        cp "$root/$mode.assign-race-left.body" "$root/$mode.assign-race.body"
        jq -e '. == {error:"board_already_assigned"}' "$root/$mode.assign-race-right.body"
    else
        cp "$root/$mode.assign-race-right.body" "$root/$mode.assign-race.body"
        jq -e '. == {error:"board_already_assigned"}' "$root/$mode.assign-race-left.body"
    fi
    card_snapshot "$race" | jq -e '
        .card.board == "work" and .card.revision == 10 and (.card.stage_history | length) == 1 and (.audit | length) == 1'

    card_snapshot "$rollback" > "$root/$mode.assign-rollback.before"
    patch "$mode" assign-rollback "$rollback" \
        '{"board":"work","stages":["planning"],"title":"Must roll back","metadata":{"reject":true}}' 500
    card_snapshot "$rollback" | cmp "$root/$mode.assign-rollback.before" -
    check_late_assignment "$mode" assign-revision "${assignment_prefix}2" '' work_item_update_conflict
    check_late_assignment "$mode" assign-board-conflict "${assignment_prefix}6" work board_already_assigned
}

check_source_metadata() {
    local mode=$1 prefix=72000000-0000-4000-8000-00000000008 labels merged
    labels='{"metadata":{"labels":["fresh",{"name":""},17,{"name":"active"}],"externalSourceMissingAt":"ignored","factoryPullRequestReconciliation":null}}'
    merged='{"metadata":{"keep":null,"identifier":"GL-NEW","state":"closed","author":"","labels":[{"name":"bug"},false,""]}}'

    card_snapshot "${prefix}1" > "$root/$mode.github-before.json"
    patch "$mode" github-source-only "${prefix}1" "$labels" 200
    card_snapshot "${prefix}1" > "$root/$mode.github-source-only.json"
    patch "$mode" github-repeat "${prefix}1" "$labels" 200
    card_snapshot "${prefix}1" > "$root/$mode.github-repeat.json"
    cmp "$root/$mode.github-source-only.body" "$root/$mode.github-repeat.body"
    diff -u <(jq 'del(.audit)' "$root/$mode.github-source-only.json") <(jq 'del(.audit)' "$root/$mode.github-repeat.json")
    patch "$mode" github-rollback "${prefix}1" \
        '{"title":"Must roll back","metadata":{"labels":["must roll back"],"reject":true}}' 500
    card_snapshot "${prefix}1" > "$root/$mode.github-rollback.json"
    cmp "$root/$mode.github-repeat.json" "$root/$mode.github-rollback.json"
    patch "$mode" github-clear "${prefix}1" '{"metadata":null}' 200
    card_snapshot "${prefix}1" > "$root/$mode.github-clear.json"
    jq -en --slurpfile i "$root/$mode.github-before.json" --slurpfile n "$root/$mode.github-source-only.json" \
        --slurpfile r "$root/$mode.github-repeat.json" --slurpfile c "$root/$mode.github-clear.json" '
        $i[0] as $i | $n[0] as $n | $r[0] as $r | $c[0] as $c |
        $n.work == $i.work and $c.work == $i.work and
        ($n.card | del(.changed_at)) == ($i.card | del(.changed_at)) and $n.card.changed_at > $i.card.changed_at and
        $n.sources[1] == $i.sources[1] and $c.sources[1] == $i.sources[1] and
        $n.sources[0].revision == $i.sources[0].revision + 1 and
        $n.sources[0].synced_at > $i.sources[0].synced_at and $n.sources[0].updated_at > $i.sources[0].updated_at and
        $n.sources[0].metadata == ($i.sources[0].metadata + {labels:["fresh",{name:""},17,{name:"active"}]}) and
        $n.sources[0].labels == ["fresh","","active"] and
        ([$n.sources[0].key, $n.sources[0].state, $n.sources[0].author] == ["stored-key","raw-state","raw-author"]) and
        ($r.audit | map(select(.metadata.fields == ["metadata"])) | length) == 2 and
        $c.card.metadata == null and $c.card.revision == $n.card.revision + 1 and
        $c.sources[0].key == $n.sources[0].key and $c.sources[0].state == null and $c.sources[0].author == null and
        $c.sources[0].labels == [] and $c.sources[0].metadata == null and
        $c.sources[0].revision == $n.sources[0].revision + 1'

    patch "$mode" gitlab-mixed "${prefix}2" "$merged" 200
    card_snapshot "${prefix}2" > "$root/$mode.gitlab-mixed.json"
    jq -e '.card.metadata == {keep:null} and .card.revision == 8 and .work.revision == 4 and
        .sources[0].revision == 4 and .sources[0].key == "GL-NEW" and .sources[0].state == "closed" and
        .sources[0].author == null and .sources[0].labels == ["bug",""]' "$root/$mode.gitlab-mixed.json"
    patch "$mode" gitlab-url-fallback "${prefix}2" '{"metadata":{"identifier":null}}' 200
    card_snapshot "${prefix}2" > "$root/$mode.gitlab-url-fallback.json"
    jq -e '.sources[0].key == "group/sub/project#3" and .sources[0].revision == 5 and .card.revision == 8' \
        "$root/$mode.gitlab-url-fallback.json"

    patch "$mode" github-pull "${prefix}3" '{"metadata":{"githubPullRequestNumber":null,"number":2.5}}' 200
    card_snapshot "${prefix}3" > "$root/$mode.github-pull.json"
    jq -e '.sources[0].key == "#2.5" and .sources[0].revision == 4 and .card.revision == 7' "$root/$mode.github-pull.json"
    patch "$mode" gitlab-pull "${prefix}4" '{"metadata":{"merged":true,"gitlabMergeRequestIid":9}}' 200
    card_snapshot "${prefix}4" > "$root/$mode.gitlab-pull.json"
    jq -e '.sources[0].key == "stored-mr-key" and .sources[0].state == "merged" and
        .sources[0].revision == 4 and .card.revision == 7' "$root/$mode.gitlab-pull.json"

    patch "$mode" jira "${prefix}6" \
        '{"metadata":{"identifier":"","key":"ENG-4","author":null,"creator":"jira-creator","state":"closed","merged":true}}' 200
    card_snapshot "${prefix}6" > "$root/$mode.jira.json"
    jq -e '.card.metadata == {keep:true,merged:true} and .card.revision == 8 and
        (.sources[0] | .revision == 4 and .key == "ENG-4" and .author == "jira-creator" and .state == "closed" and
        (.metadata | has("merged") | not))' "$root/$mode.jira.json"

    patch "$mode" linear "${prefix}7" \
        '{"metadata":{"identifier":null,"linearState":"completed","state":"otherwise","author":"","creator":"","linearCreator":"linear-user"}}' 200
    card_snapshot "${prefix}7" > "$root/$mode.linear.json"
    jq -e '.sources[0] | .revision == 4 and .key == null and .author == "linear-user" and .state == "completed"' \
        "$root/$mode.linear.json"

    patch "$mode" incidentio "${prefix}8" \
        '{"metadata":{"identifier":"INC-7","incidentioState":"resolved","state":"otherwise","author":null,"creator":"incident-user","source":{"ticket":"external"}}}' 200
    card_snapshot "${prefix}8" > "$root/$mode.incidentio.json"
    jq -e '.sources[0] | .revision == 4 and .key == "INC-7" and .author == "incident-user" and .state == "resolved" and
        .metadata.source == {ticket:"external"}' "$root/$mode.incidentio.json"

    patch "$mode" slack-thread "${prefix}9" \
        '{"metadata":{"githubIssueNumber":123,"identifier":"ignored-key","state":"ignored-state","author":"thread-user"}}' 200
    card_snapshot "${prefix}9" > "$root/$mode.slack-thread.json"
    jq -e '.card.metadata == {keep:true,githubIssueNumber:123} and
        (.sources[0] | .revision == 4 and .key == "unchanged-key" and .state == "unchanged-state" and .author == "thread-user")' \
        "$root/$mode.slack-thread.json"

    patch "$mode" custom-attached-only "${prefix}a" \
        '{"metadata":{"identifier":"CUSTOM-2","state":"archived","author":"","creator":"not-an-author","merged":true}}' 200
    card_snapshot "${prefix}a" > "$root/$mode.custom-attached-only.json"
    jq -e '.card.metadata == {keep:true,merged:true} and (.sources[0] |
        .role == "attached" and .revision == 4 and .key == "CUSTOM-2" and .author == null and .state == "archived")' \
        "$root/$mode.custom-attached-only.json"
}

for mode in original native; do
    sql -f "$fixtures"
    start "$mode"
    snapshot > "$root/$mode.before.json"
    patch "$mode" title "$manual" '{"title":"  Renamed manual  ","expectedRevision":999999}' 200
    snapshot > "$root/$mode.title.json"
    patch "$mode" repeat "$manual" '{"title":"Renamed manual"}' 200
    snapshot > "$root/$mode.repeat.json"
    cmp "$root/$mode.title.body" "$root/$mode.repeat.body"
    diff -u <(jq -c 'del(.audit)' "$root/$mode.title.json") <(jq -c 'del(.audit)' "$root/$mode.repeat.json")
    jq -e --slurpfile title "$root/$mode.title.json" \
        'def audit($label):
            .audit[] | select(.context.userAgent == ("scarlett-patch-replay/" + $label)) | del(.context.userAgent);
         (.audit | length) == ($title[0].audit | length) + 1 and
         audit("repeat") == ($title[0] | audit("title"))' \
        "$root/$mode.repeat.json"
    patch "$mode" clear "$manual" '{"description":" \t "}' 200
    snapshot > "$root/$mode.clear.json"
    patch "$mode" source "$sourced" '{"title":"  Renamed source  "}' 200
    snapshot > "$root/$mode.source.json"
    patch "$mode" merge "$manual" '{"metadata":{"keep":null,"added":true,"factoryRuleMaterializationKey":"discard"},"sessions":{"execute":{"sessionId":"new-session","branch":"feature","threadId":"new-thread","startedBy":"other","ignored":true}}}' 200
    snapshot > "$root/$mode.merge.json"
    patch "$mode" null "$manual" '{"metadata":null}' 200
    snapshot > "$root/$mode.null.json"
    patch "$mode" rollback "$manual" '{"title":"Must roll back","metadata":{"reject":true}}' 500
    snapshot > "$root/$mode.rollback.json"
    cmp "$root/$mode.null.json" "$root/$mode.rollback.json"
    patch "$mode" race-title "$manual" '{"title":"Concurrent title"}' 200 & race_title=$!
    patch "$mode" race-description "$manual" '{"description":"Concurrent text"}' 200 & race_description=$!
    wait "$race_title"
    wait "$race_description"
    snapshot > "$root/$mode.race.json"
    "$feed_checks" "$port"
    check_relations "$mode"
    check_assignments "$mode"
    check_source_metadata "$mode"
    stop
    jq -e --slurpfile description "$root/$mode.race-description.body" \
        --slurpfile title "$root/$mode.race-title.body" '
      $title[0].workItem.title == "Concurrent title" and
      $description[0].workItem.description == "Concurrent text" and
      (.audit | map(select((.context.userAgent // "") | startswith("scarlett-patch-replay/race-"))) |
       sort_by(.metadata.fields) | map([.metadata.fields[0], .targets[0].name])) ==
        [["description", $description[0].workItem.title], ["title", $title[0].workItem.title]]
    ' "$root/$mode.race.json"
    jq -en --slurpfile initial "$root/$mode.before.json" --slurpfile title "$root/$mode.title.json" \
        --slurpfile clear "$root/$mode.clear.json" --slurpfile source "$root/$mode.source.json" \
        --slurpfile merge "$root/$mode.merge.json" --slurpfile null "$root/$mode.null.json" \
        --slurpfile race "$root/$mode.race.json" '
      $initial[0] as $i | $title[0] as $t | $clear[0] as $d | $source[0] as $s |
      $merge[0] as $m | $null[0] as $n | $race[0] as $r |
      $t.cards[0].revision == $i.cards[0].revision + 1 and $t.work[0].revision == $i.work[0].revision + 1 and
      $t.cards[0].updated_at > $i.cards[0].updated_at and $t.cards[0].changed_at > $i.cards[0].changed_at and
      $d.work[0].description == null and $d.work[0].revision == $t.work[0].revision + 1 and
      $s.cards[1].changed_at > $i.cards[1].changed_at and $s.cards[1].updated_at == $i.cards[1].updated_at and
      $s.cards[1].revision == $i.cards[1].revision and $s.work[1].revision == $i.work[1].revision + 1 and
      $s.sources == $i.sources and $m.cards[0].sessions.planning == $i.cards[0].sessions.planning and
      $m.cards[0].sessions.execute == {sessionId:"new-session", branch:"feature", threadId:"new-thread", startedBy:"local"} and
      $m.cards[0].metadata == {keep:null, added:true, untouched:true, factoryPullRequestReconciliation:"open"} and
      ($m.audit[] | select(.context.userAgent == "scarlett-patch-replay/merge") | .metadata.fields) ==
        ["sessions", "metadata"] and $n.cards[0].metadata == null and
      $r.cards[0].revision == $n.cards[0].revision + 2 and $r.work[0].revision == $n.work[0].revision + 2 and
      $r.work[0].title == "Concurrent title" and $r.work[0].description == "Concurrent text"'
done

for step in title repeat clear source merge null parent-set parent-repeat parent-clear parent-clear-repeat; do
    diff -u <(jq -S '.workItem |= (del(.updatedAt, .changedAt) | .workItem |= del(.updatedAt))' "$root/original.$step.body") \
        <(jq -S '.workItem |= (del(.updatedAt, .changedAt) | .workItem |= del(.updatedAt))' "$root/native.$step.body")
done
for step in assign assign-custom assign-race; do
    filter='.workItem |= (.updatedAt as $now | del(.updatedAt, .changedAt) | .stageHistory |= map(with_entries(
        if (.key == "enteredAt" or .key == "exitedAt") and .value == $now then .value = "<assignment>" else . end)))'
    diff -u <(jq -S "$filter" "$root/original.$step.body") <(jq -S "$filter" "$root/native.$step.body")
done
for step in before title repeat clear source merge null rollback race; do
    filter='.cards |= map(del(.updated_at, .changed_at)) | .work |= map(del(.updated_at))'
    # Either writer can go first. The per-mode audit target was checked against
    # the card seen by that request, including its title at the time.
    if [[ $step == race ]]; then
        filter+=' | (.audit[] | select(.context.userAgent == "scarlett-patch-replay/race-description").targets[0]) |= del(.name) | .audit |= sort'
    fi
    diff -u <(jq -S "$filter" "$root/original.$step.json") <(jq -S "$filter" "$root/native.$step.json")
done
for step in github-source-only github-repeat github-clear gitlab-mixed gitlab-url-fallback github-pull gitlab-pull \
    jira linear incidentio slack-thread custom-attached-only; do
    filter='.workItem |= (del(.updatedAt, .changedAt) | .workItem |=
        (del(.syncedAt) | .sources |= map(del(.syncedAt, .updatedAt))))'
    diff -u <(jq -S "$filter" "$root/original.$step.body") <(jq -S "$filter" "$root/native.$step.body")
    filter='.card |= del(.updated_at, .changed_at) | .sources |= map(del(.synced_at, .updated_at))'
    diff -u <(jq -S "$filter" "$root/original.$step.json") <(jq -S "$filter" "$root/native.$step.json")
done
printf 'Matched local PATCH responses, source metadata, parent relations, first board assignments, feed and cursor behavior, split-row and audit changes, concurrency, and rollback.\n'
