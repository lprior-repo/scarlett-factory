#!/usr/bin/env bash
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/wait-ready.sh"
ORIGINAL_HOME=$(original_home)

if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
    ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'The board edit replay needs the disposable parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use a loopback-only namespace.\n' >&2; exit 2; }
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
root=$(mktemp -d "${TMPDIR:-/tmp}/board-replace-replay.XXXXXX")
printf 'Board edit recording: %s\n' "$root"
wrapper=$root/native
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$wrapper"
chmod +x "$wrapper"
project=f2100000-0000-4000-8000-000000000001
foreign=a1000000-0000-4000-8000-000000000007
collection=/web/factory/projects/$project/boards
path=$collection/oracle-board
base=http://127.0.0.1:4133
server=
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop_server() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
trap stop_server EXIT
serve() {
    local log=$1
    shift
    PORT=${base##*:} setsid "$@" > "$log" 2>&1 &
    server=$!
    wait_ready "$base/health" "$server" || { cat "$log" >&2; return 1; }
}
request() {
    local method=$1 route=$2 data=$3 output=$4
    curl -sS --max-time 15 -o "$output" -w '%{http_code}' -X "$method" \
        -H 'Content-Type: application/json' -H 'User-Agent: BoardReplaceParity/1.0' \
        --data-binary "@$data" "$base$route"
}
get() { curl -fsS --max-time 10 "$base$1"; }

cat > "$root/create.json" <<'JSON'
{"key":"oracle-board","name":"Oracle Board","description":null,"phases":[{"key":"intake","name":"Intake","kind":"resting"},{"key":"build","name":"Build","kind":"working","runner":{"context":"work"},"nextPhases":["done"],"autoStart":true,"autoStartWhen":{"operator":"AND","conditions":[{"field":"item.labels","operator":"contains","value":"ready"}]},"exitTool":{"id":"submit_fixture","autoApprove":false},"tools":["factory_review_source"]},{"key":"done","name":"Done","kind":"terminal","nextPhases":[]}]}
JSON
jq 'del(.key, .description, .phases[1].runner, .phases[1].exitTool.autoApprove) |
    .expectedRevision=1 | .phases[0].nextPhases=["build","build","done"] |
    .phases[1].tools += ["factory_review_source"] | del(.phases[2].nextPhases)' \
    "$root/create.json" > "$root/equivalent.json"
jq 'del(.key) | .expectedRevision=1 | .name="Oracle Board v2" | .description="Saved replacement" |
    .phases += [{key:"qa",name:"QA",kind:"resting",nextPhases:["done"]}]' \
    "$root/create.json" > "$root/changed.json"
jq '.expectedRevision=2 | .name="Race winner"' "$root/changed.json" > "$root/race.json"
jq '.expectedRevision=3 | .name="Late rollback"' "$root/changed.json" > "$root/rollback.json"
jq '.phases |= (map(select(.key != "build")) | map(if .key == "done" then .kind="resting" else . end))' \
    "$root/changed.json" > "$root/occupied.json"

reset_state() {
    pg <<SQL
BEGIN;
DELETE FROM factory_board_items WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_work_items WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='local' AND id='$project';
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','local','local','Synthetic board edit project',now(),now());
COMMIT;
SQL
}
snapshot() {
    pg <<SQL
SELECT jsonb_build_object(
    'board',(SELECT to_jsonb(b) FROM factory_boards b WHERE org_id='local' AND factory_project_id='$project' AND board_key='oracle-board'),
    'phases',(SELECT jsonb_agg(to_jsonb(p) ORDER BY position) FROM factory_board_phases p WHERE org_id='local' AND factory_project_id='$project' AND board_key='oracle-board'),
    'versions',(SELECT to_jsonb(v) FROM factory_board_definition_versions v WHERE org_id='local' AND factory_project_id='$project'),
    'audits',(SELECT jsonb_agg(to_jsonb(a) ORDER BY action,targets::text) FROM audit_events a WHERE org_id='local' AND factory_project_id='$project'));
SQL
}
occupy() {
    pg <<SQL
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES ('f2110000-0000-4000-8000-000000000001','local','$project','Synthetic card running',now(),now()),
       ('f2110000-0000-4000-8000-000000000002','local','$project','Synthetic card done',now(),now());
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at)
VALUES ('f2120000-0000-4000-8000-000000000001','local','$project','f2110000-0000-4000-8000-000000000001','oracle-board','["build","build","done"]','[]','{}','local',now(),now()),
       ('f2120000-0000-4000-8000-000000000002','local','$project','f2110000-0000-4000-8000-000000000002','oracle-board','["done"]','[]','{}','local',now(),now());
SQL
}
exercise() {
    local dir=$1 job_a job_b success loser
    mkdir -p "$dir"
    [[ $(request POST "$collection" "$root/create.json" "$dir/create.body") == 201 ]]
    snapshot > "$dir/before.json"
    [[ $(request PATCH "$path" "$root/equivalent.json" "$dir/no-op.body") == 200 ]]
    cmp "$dir/create.body" "$dir/no-op.body"
    snapshot > "$dir/after-no-op.json"
    cmp "$dir/before.json" "$dir/after-no-op.json"
    [[ $(request PATCH "$path" "$root/changed.json" "$dir/changed.body") == 200 ]]
    get "$path" > "$dir/detail.body"
    cmp "$dir/changed.body" "$dir/detail.body"
    get "$collection" > "$dir/catalog.body"
    jq -e '.boards[] | select(.id == "oracle-board") | .name == "Oracle Board v2" and [.phases[].id] == ["intake","build","done","qa"]' "$dir/catalog.body" >/dev/null
    snapshot > "$dir/changed.json"
    jq -e --slurpfile before "$dir/before.json" '
        .board.revision == 2 and .board.name == "Oracle Board v2" and .board.description == "Saved replacement" and
        (.board | [.id,.position,.created_by,.created_at]) == ($before[0].board | [.id,.position,.created_by,.created_at]) and
        .versions.version != $before[0].versions.version and
        ([.audits[] | select(.action == "factory.board.updated") | .targets[0]] == [{type:"board",id:"oracle-board",name:"Oracle Board v2"}])' "$dir/changed.json" >/dev/null
    [[ $(request PATCH "$path" "$root/changed.json" "$dir/stale.body") == 409 ]]
    occupy
    [[ $(request PATCH "$path" "$root/occupied.json" "$dir/occupied.body") == 409 ]]
    jq -e '.error == "phase_in_use" and .phases == {build:1,done:2} and (.message | contains("\"build\" (1), \"done\" (2)"))' "$dir/occupied.body" >/dev/null
    snapshot > "$dir/after-refused.json"
    cmp "$dir/changed.json" "$dir/after-refused.json"
    request PATCH "$path" "$root/race.json" "$dir/a.body" > "$dir/a.status" & job_a=$!
    request PATCH "$path" "$root/race.json" "$dir/b.body" > "$dir/b.status" & job_b=$!
    wait "$job_a" "$job_b"
    [[ $(sort "$dir/"{a,b}.status | paste -sd, -) == 200,409 ]]
    success=a loser=b
    if [[ $(<"$dir/a.status") != 200 ]]; then success=b loser=a; fi
    cp "$dir/$success.body" "$dir/race-success.body"
    cp "$dir/$loser.body" "$dir/race-stale.body"
    snapshot > "$dir/before-failure.json"
    [[ $(request PATCH "$path" "$root/rollback.json" "$dir/rollback.body") == 500 ]]
    snapshot > "$dir/after-failure.json"
    cmp "$dir/before-failure.json" "$dir/after-failure.json"
    jq -S '.board |= del(.id,.created_at,.updated_at) | .phases |= map(del(.id)) |
        .versions |= del(.id,.version,.updated_at) | .audits |= map(del(.id,.occurred_at))' \
        "$dir/after-failure.json" > "$dir/normalized.json"
    jq -e '.board.revision == 3 and .board.name == "Race winner" and
        ([.audits[] | select(.action == "factory.board.updated")] | length) == 2' "$dir/normalized.json" >/dev/null
    exercise_work_board_metadata "$dir/work-edit"
}
exercise_work_board_metadata() {
    local dir=$1 work_path=$collection/work
    mkdir -p "$dir"
    get "$work_path" > "$dir/before.body"
    jq '.board | .name="Work metadata parity" | .description="Default board metadata edit" |
        .phases |= map(if .key == "intake" then (.name="Queue" | .description="Waiting for work")
            elif .key == "planning" then (.name="Plan" | .description="Planning label") else . end) |
        {name,description,phases,expectedRevision:.revision}' "$dir/before.body" > "$dir/patch.json"
    [[ $(request PATCH "$work_path" "$dir/patch.json" "$dir/edited.body") == 200 ]]
    get "$work_path" > "$dir/after.body"
    cmp "$dir/edited.body" "$dir/after.body"
    jq -e '.board.name == "Work metadata parity" and .board.description == "Default board metadata edit" and
        ([.board.phases[] | select(.key == "intake") | [.name,.description]] == [["Queue","Waiting for work"]]) and
        ([.board.phases[] | select(.key == "planning") | [.name,.description]] == [["Plan","Planning label"]])' \
        "$dir/after.body" >/dev/null
    jq -S '[.board.phases[] | del(.name,.description)]' "$dir/before.body" > "$dir/config-before.json"
    jq -S '[.board.phases[] | del(.name,.description)]' "$dir/after.body" > "$dir/config-after.json"
    cmp "$dir/config-before.json" "$dir/config-after.json"
}

pg <<SQL
CREATE FUNCTION reject_board_replace_version_fixture() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN
  IF NEW.org_id = 'local' AND NEW.factory_project_id = '$project' AND EXISTS (
    SELECT 1 FROM factory_boards WHERE org_id = NEW.org_id AND factory_project_id = NEW.factory_project_id
      AND board_key = 'oracle-board' AND name = 'Late rollback'
  ) THEN
    RAISE EXCEPTION 'board edit parity rollback fixture';
  END IF;
  RETURN NEW;
END
\$\$;
CREATE TRIGGER reject_board_replace_version_fixture BEFORE INSERT OR UPDATE ON factory_board_definition_versions
FOR EACH ROW EXECUTE FUNCTION reject_board_replace_version_fixture();
SQL
reset_state
serve "$root/original.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
exercise "$root/original"
stop_server
reset_state
serve "$root/native.log" "$wrapper"
exercise "$root/native-live"
stop_server
for kind in create no-op changed detail catalog stale occupied race-success race-stale rollback; do
    cmp "$root/original/$kind.body" "$root/native-live/$kind.body"
done
cmp "$root/original/work-edit/edited.body" "$root/native-live/work-edit/edited.body"
cmp "$root/original/work-edit/config-after.json" "$root/native-live/work-edit/config-after.json"
cmp "$root/original/normalized.json" "$root/native-live/normalized.json"

review_path=$collection/review
jq -cn '{name:"Review",description:null,expectedRevision:1,phases:[{key:"todo",name:"Todo",kind:"resting"}]}' > "$root/review.json"
review_seed() {
    pg <<SQL
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project' AND board_key='review';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project' AND board_key='review';
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('75000000-0000-4000-8000-0000000001a1', 'local', '$project', 'review', 'Review', 0, 1,
        'factory', '2026-02-01T00:00:00Z', 'factory', '2026-02-01T00:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES ('75000000-0000-4000-8000-0000000001b0', 'local', '$project', 'review', 'intake', 0, 'Intake', 'resting', NULL, '["review","done","canceled"]', false, NULL),
       ('75000000-0000-4000-8000-0000000001b1', 'local', '$project', 'review', 'review', 1, 'Reviewing', 'working', NULL, '["intake","done","canceled"]', false, NULL),
       ('75000000-0000-4000-8000-0000000001b2', 'local', '$project', 'review', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('75000000-0000-4000-8000-0000000001b3', 'local', '$project', 'review', 'canceled', 3, 'Canceled', 'terminal', NULL, '[]', false, NULL);
SQL
}
exercise_review_seed() {
    local dir=$1
    mkdir -p "$dir"
    [[ $(request PATCH "$review_path" "$root/review.json" "$dir/review.body") == 200 ]]
    jq -e '.board.key=="review" and .board.revision==2 and [.board.phases[].key]==["todo"]' "$dir/review.body" >/dev/null
    pg -c "SELECT id||','||revision||','||created_by FROM factory_boards WHERE org_id='local' AND factory_project_id='$project' AND board_key='review'" > "$dir/review-row.txt"
    [[ $(<"$dir/review-row.txt") == 75000000-0000-4000-8000-0000000001a1,2,factory ]]
}
reset_state
serve "$root/original-review.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
review_seed
exercise_review_seed "$root/original-review"
stop_server
reset_state
serve "$root/native-review.log" "$wrapper"
review_seed
exercise_review_seed "$root/native-review"
stop_server
for kind in review.body review-row.txt; do
    cmp "$root/original-review/$kind" "$root/native-review/$kind"
done

jq -cn --arg path "$path" --arg project "$project" --arg foreign "$foreign" --slurpfile changed "$root/changed.json" '
    def patch($name; $path; $body): {name:$name,method:"PATCH",path:$path,body:$body};
    def target($id): $path|sub($project;$id);
    patch("bad-project-before-json";target("bad-project");"{"),
    patch("uppercase-project-before-json";target($project|ascii_upcase);"{"),
    patch("foreign-project-before-json";target($foreign);"{"),
    patch("invalid-json";$path;"{"),
    patch("empty-definition";$path;"{}"),
    patch("revision-not-coerced";$path;($changed[0]|.expectedRevision="3"|tojson)),
    patch("fractional-revision";$path;($changed[0]|.expectedRevision=1.5|tojson)),
    patch("zero-revision";$path;($changed[0]|.expectedRevision=0|tojson)),
    patch("extra-field";$path;($changed[0]|.key="oracle-board"|tojson)),
    patch("stale-revision";$path;($changed[0]|tojson)),
    patch("missing-board";($path|sub("oracle-board";"missing-board"));($changed[0]|tojson)),
    patch("unknown-skill-before-stale";$path;($changed[0]|.phases[1].runner.skill="absent-parity-skill"|tojson))
' > "$root/inputs.jsonl"
snapshot > "$root/before-record.json"
"$recorder" app record "$root" --name board-replace --http --no-traps \
    --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 120 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$root" --build "$wrapper" --json > "$root/replay.json" || {
    cat "$root/replay.json" >&2
    exit 1
}
jq -e '.passed == 12 and .total == 12 and .fallback.names == []' "$root/replay.json"
snapshot > "$root/after-record.json"
cmp "$root/before-record.json" "$root/after-record.json"
printf 'PASS ordinary board edit: exact HTTP and PostgreSQL, equivalent no-op, occupancy ordering, concurrent edit and late rollback.\n'
