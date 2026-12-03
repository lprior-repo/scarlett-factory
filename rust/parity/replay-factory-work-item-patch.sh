#!/usr/bin/env bash
# Run only with a warmed, disposable Factory database and unshared loopback.
set -euo pipefail
if (($# != 3)); then
    printf 'usage: %s <lab-repo> <native-rust-anything-bin> <candidate-bin>\n' "$0" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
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
root=$(mktemp -d "$lab/work-item-patch-replay.XXXXXX")
printf 'Work-item PATCH replay artifacts: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
project=a1000000-0000-4000-8000-000000000001
manual=72000000-0000-4000-8000-000000000011
sourced=72000000-0000-4000-8000-000000000012
port=43763
pid=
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
cleanup() {
    stop
    sql <<'SQL' >/dev/null 2>&1 || true
DROP TRIGGER IF EXISTS parity_reject_board_patch ON factory_board_items;
DROP FUNCTION IF EXISTS parity_reject_board_patch();
SQL
}
trap cleanup EXIT
start() {
    if [[ $1 == original ]]; then
        setsid env PORT=$port npm run dev > "$root/$1.log" 2>&1 &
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
    --inputs "$refusals" --ready 'GET /health' --ready-timeout 30 -- npm run dev
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/refusals.json" || {
    jq '{passed,total,fallback,groups}' "$root/refusals.json"
    exit 1
}
jq -e --argjson count "$(wc -l < "$refusals")" \
    '.total == $count and .passed == .total and .fallback.names == []' "$root/refusals.json"

sql <<'SQL'
CREATE FUNCTION parity_reject_board_patch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id = '72000000-0000-4000-8000-000000000011' AND NEW.metadata::jsonb @> '{"reject":true}' THEN
        RAISE EXCEPTION 'parity board write failed after the split work-row update';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER parity_reject_board_patch BEFORE UPDATE ON factory_board_items
    FOR EACH ROW EXECUTE FUNCTION parity_reject_board_patch();
SQL

patch() {
    local mode=$1 label=$2 card=$3 body=$4 expected=$5 actual
    actual=$(curl -sS --max-time 10 -X PATCH -H "Origin: http://127.0.0.1:$port" \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data-binary "$body" -o "$root/$mode.$label.body" -w '%{http_code}' \
        "http://127.0.0.1:$port/web/factory/work-items/$card")
    if [[ $actual != "$expected" ]]; then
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
    'audit', (SELECT coalesce(jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY a.ctid), '[]'::jsonb)
        FROM audit_events a WHERE a.org_id = 'local' AND a.factory_project_id = '$project'
            AND a.action = 'factory.work_item.updated'
            AND (a.targets::jsonb -> 0 ->> 'id') IN ('$manual', '$sourced'))
);
SQL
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
        '(.audit | length) == ($title[0].audit | length) + 1 and .audit[-1] == $title[0].audit[-1]' \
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
    python3 "$source_dir/factory-feed-checks.py" "$port"
    stop
    jq -e --slurpfile description "$root/$mode.race-description.body" \
        --slurpfile title "$root/$mode.race-title.body" '
      $title[0].workItem.title == "Concurrent title" and
      $description[0].workItem.description == "Concurrent text" and
      (.audit[-2:] | sort_by(.metadata.fields) | map([.metadata.fields[0], .targets[0].name])) ==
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
      $m.audit[-1].metadata.fields == ["sessions", "metadata"] and $n.cards[0].metadata == null and
      $r.cards[0].revision == $n.cards[0].revision + 2 and $r.work[0].revision == $n.work[0].revision + 2 and
      $r.work[0].title == "Concurrent title" and $r.work[0].description == "Concurrent text"'
done

for step in title repeat clear source merge null; do
    diff -u <(jq -S '.workItem |= (del(.updatedAt, .changedAt) | .workItem |= del(.updatedAt))' "$root/original.$step.body") \
        <(jq -S '.workItem |= (del(.updatedAt, .changedAt) | .workItem |= del(.updatedAt))' "$root/native.$step.body")
done
for step in before title repeat clear source merge null rollback race; do
    filter='.cards |= map(del(.updated_at, .changed_at)) | .work |= map(del(.updated_at))'
    # Either writer can go first. The per-mode audit target was checked against
    # the card seen by that request, including its title at the time.
    if [[ $step == race ]]; then
        filter+=' | .audit |= (.[:-2] + (.[-2:] | sort_by(.metadata.fields) | .[0].targets[0] |= del(.name)))'
    fi
    diff -u <(jq -S "$filter" "$root/original.$step.json") <(jq -S "$filter" "$root/native.$step.json")
done
printf 'Matched local PATCH responses, feed and cursor behavior, split-row and audit changes, concurrency, and rollback.\n'
