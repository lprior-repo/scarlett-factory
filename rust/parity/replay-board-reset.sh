#!/usr/bin/env bash
# Record original Work reset behavior, then compare native-only HTTP and durable state.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    echo "usage: $0 <installed-original-lab> <rust-anything> <native-candidate>" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    echo 'refusing non-disposable parity database' >&2; exit 1
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { echo 'replay requires loopback-only network namespace' >&2; exit 1; }
done </proc/net/dev
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
[[ -x $lab/node_modules/.bin/mastra ]] || { echo 'installed original lab dependencies missing' >&2; exit 1; }
[[ ! -e $lab/.env && ! -e $lab/.env.local ]] || { echo 'refusing runtime env files in original lab' >&2; exit 1; }
root=$(mktemp -d "${TMPDIR:-/tmp}/board-reset-replay.XXXXXX")
printf 'Board reset replay: %s\n' "$root"
wrapper=$root/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$wrapper"
chmod +x "$wrapper"
project=f1000000-0000-4000-8000-000000000001
org=local
project_path=/web/factory/projects/$project
base=http://127.0.0.1:4133
server=
project_owned=0
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop_server() {
    if [[ -n $server ]]; then kill -TERM -- "-$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=; fi
}
cleanup() {
    stop_server
    if ((project_owned)); then clear_project; fi
}
trap cleanup EXIT
clear_project() {
    pg <<SQL
DELETE FROM factory_board_items WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_work_items WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_intake_decisions WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_intake_routes WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_intake_route_locks WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM audit_events WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='$org' AND id='$project';
SQL
}
add_project() {
    pg <<SQL
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','$org','local','Board reset synthetic project',now(),now());
SQL
}
reset_db() {
    clear_project
    add_project
}
dump_state() {
    pg -F $'\t' >"$1" <<SQL
SELECT 'board', to_jsonb(t)-ARRAY['id','created_at','updated_at'] FROM factory_boards t
 WHERE org_id='$org' AND factory_project_id='$project' ORDER BY board_key;
SELECT 'phase', to_jsonb(t)-ARRAY['id','created_at','updated_at'] FROM factory_board_phases t
 WHERE org_id='$org' AND factory_project_id='$project' ORDER BY board_key,position;
SELECT 'version', to_jsonb(t)-ARRAY['id','created_at','updated_at','version'] FROM factory_board_definition_versions t
 WHERE org_id='$org' AND factory_project_id='$project';
SELECT 'audit', to_jsonb(t)-ARRAY['id','occurred_at','created_at','updated_at'] FROM audit_events t
 WHERE org_id='$org' AND factory_project_id='$project' ORDER BY action, targets::text;
SQL
}
start_server() {
    local label=$1 command=$2
    base=http://127.0.0.1:4133
    PORT=4133 RUST_ANYTHING_FALLBACK_JOURNAL="$root/$label.journal" \
        setsid bash -c "$command" >"$root/$label.log" 2>&1 &
    server=$!
    for ((attempt=0; attempt<600; attempt++)); do
        if curl -fsS --max-time 2 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$server" || break
        sleep 0.2
    done
    cat -- "$root/$label.log" >&2
    return 1
}
cold_reset() {
    local label=$1 command=$2 dir status version_before
    dir=$root/$label
    mkdir -p "$dir"
    clear_project
    start_server "$label" "$command"
    add_project
    [[ -z $(pg -c "SELECT revision FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project'") ]]
    status=$(curl -sS --max-time 15 -o "$dir/first.body" -w '%{http_code}' \
        -H 'Content-Type: application/json' --data '{"expectedRevision":1}' "$base$project_path/boards/work/reset")
    [[ $status == 200 ]] || { cat "$dir/first.body" >&2; exit 1; }
    jq -e '.board.name == "Work" and .board.revision == 2 and any(.board.phases[]; .key == "triage")' "$dir/first.body" >/dev/null
    version_before=$(pg -c "SELECT version FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project'")
    status=$(curl -sS --max-time 15 -o "$dir/repeat.body" -w '%{http_code}' \
        -H 'Content-Type: application/json' --data '{"expectedRevision":2}' "$base$project_path/boards/work/reset")
    [[ $status == 200 ]] || { cat "$dir/repeat.body" >&2; exit 1; }
    jq -e '.board.revision == 3' "$dir/repeat.body" >/dev/null
    [[ $(pg -c "SELECT version FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project'") != "$version_before" ]]
    [[ $(pg -c "SELECT count(*) FROM audit_events WHERE org_id='$org' AND factory_project_id='$project' AND action='factory.board.reset'") == 2 ]]
    curl -fsS --max-time 15 -H 'Content-Type: application/json' \
        --data '{"key":"reset-oracle-custom","name":"Reset Oracle Custom","description":null,"phases":[{"key":"todo","name":"Todo","kind":"resting"}]}' \
        "$base$project_path/boards" >"$dir/custom.body"
    curl -fsS --max-time 15 "$base$project_path/boards/work" >"$dir/detail.body"
    cmp "$dir/repeat.body" "$dir/detail.body"
    dump_state "$dir/state.tsv"
    stop_server
}
exercise_edges() {
    local label=$1 command=$2 dir status revision version_before identity_before phases_before
    dir=$root/$label
    mkdir -p "$dir"
    reset_db
    start_server "$label" "$command"
    curl -fsS --max-time 10 -H 'Accept: application/json' "$base$project_path/boards" >"$dir/seed.body"
    pg <<SQL
UPDATE factory_boards SET name='Work oracle-mutated', revision=revision+1
 WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work';
SQL
    revision=$(pg -c "SELECT revision FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work'")
    version_before=$(pg -c "SELECT version FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project'")
    identity_before=$(pg -c "SELECT (id,position,created_by,created_at) FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work'")
    status=$(curl -sS --max-time 15 -o "$dir/identity.body" -w '%{http_code}' \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data "{\"expectedRevision\":$revision}" "$base$project_path/boards/work/reset")
    [[ $status == 200 ]]
    jq -e '.board.name=="Work" and .board.revision=='"$((revision+1))" "$dir/identity.body" >/dev/null
    [[ $(pg -c "SELECT version FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project'") != "$version_before" ]]
    [[ $(pg -c "SELECT (id,position,created_by,created_at) FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work'") == "$identity_before" ]]
    jq -e --arg project "$project" '.targets==[{"type":"board","id":"work","name":"Work oracle-mutated"}]' \
        < <(pg -c "SELECT to_jsonb(a)::text FROM audit_events a WHERE org_id='$org' AND factory_project_id='$project' AND action='factory.board.reset' ORDER BY occurred_at DESC LIMIT 1") >/dev/null
    dump_state "$dir/after-identity.tsv"
    pg <<SQL
CREATE FUNCTION fail_reset_version_fixture() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN
  IF NEW.org_id = '$org' AND NEW.factory_project_id = '$project' THEN
    RAISE EXCEPTION 'board-reset parity rollback fixture';
  END IF;
  RETURN NEW;
END
\$\$;
CREATE TRIGGER fail_reset_version_fixture BEFORE INSERT OR UPDATE ON factory_board_definition_versions
FOR EACH ROW EXECUTE FUNCTION fail_reset_version_fixture();
SQL
    revision=$(pg -c "SELECT revision FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work'")
    version_before=$(pg -c "SELECT version FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project'")
    dump_state "$dir/before-rollback.tsv"
    phases_before=$(pg -c "SELECT array_agg(id ORDER BY position) FROM factory_board_phases WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work'")
    status=$(curl -sS --max-time 15 -o "$dir/rollback.body" -w '%{http_code}' \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data "{\"expectedRevision\":$revision}" "$base$project_path/boards/work/reset")
    [[ $status == 500 ]]
    dump_state "$dir/after-rollback.tsv"
    diff -u "$dir/before-rollback.tsv" "$dir/after-rollback.tsv"
    [[ $(pg -c "SELECT version FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project'") == "$version_before" ]]
    [[ $(pg -c "SELECT array_agg(id ORDER BY position) FROM factory_board_phases WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work'") == "$phases_before" ]]
    pg -c 'DROP TRIGGER fail_reset_version_fixture ON factory_board_definition_versions; DROP FUNCTION fail_reset_version_fixture()'
    revision=$(pg -c "UPDATE factory_boards SET created_by='factory:new-project' WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work' RETURNING revision")
    status=$(curl -sS --max-time 15 -o "$dir/modern.body" -w '%{http_code}' \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data "{\"expectedRevision\":$revision}" "$base$project_path/boards/work/reset")
    [[ $status == 200 ]]
    jq -e '[.board.phases[].key] == ["intake","planning","execute","pr-review","done","canceled"] and
        all(.board.phases[]; (.nextPhases | index("triage")) == null)' "$dir/modern.body" >/dev/null
    revision=$(pg -c "UPDATE factory_boards SET revision=revision+1, name='Work oracle-mutated' WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work' RETURNING revision")
    pg <<SQL
UPDATE factory_board_phases SET kind='resting'
 WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work' AND phase_key='planning';
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,description,kind,runner,next_phases,auto_start,auto_start_when,exit_tool,tools,outcomes)
VALUES ('73000000-0000-4000-8000-0000000001f1','$org','$project','work','reset-oracle-obsolete',99,'Obsolete oracle phase',NULL,'working',NULL,NULL,false,NULL,NULL,NULL,NULL);
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES ('71000000-0000-4000-8000-0000000001f1','$org','$project','Obsolete phase card',now(),now()),
       ('71000000-0000-4000-8000-0000000001f2','$org','$project','Changed-kind phase card A',now(),now()),
       ('71000000-0000-4000-8000-0000000001f3','$org','$project','Changed-kind phase card B',now(),now());
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at)
VALUES ('72000000-0000-4000-8000-0000000001f1','$org','$project','71000000-0000-4000-8000-0000000001f1','work','["reset-oracle-obsolete"]','[]','{}','local',now(),now()),
       ('72000000-0000-4000-8000-0000000001f2','$org','$project','71000000-0000-4000-8000-0000000001f2',NULL,'["planning"]','[]','{}','local',now(),now()),
       ('72000000-0000-4000-8000-0000000001f3','$org','$project','71000000-0000-4000-8000-0000000001f3','work','["planning"]','[]','{}','local',now(),now());
SQL
    dump_state "$dir/before-occupied.tsv"
    version_before=$(pg -c "SELECT version FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project'")
    status=$(curl -sS --max-time 15 -o "$dir/occupied.body" -w '%{http_code}' \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data "{\"expectedRevision\":$revision}" "$base$project_path/boards/work/reset")
    [[ $status == 409 ]]
    jq -e '.error=="phase_in_use" and .phases=={"planning":2,"reset-oracle-obsolete":1}' "$dir/occupied.body" >/dev/null
    dump_state "$dir/after-occupied.tsv"
    diff -u "$dir/before-occupied.tsv" "$dir/after-occupied.tsv"
    [[ $(pg -c "SELECT version FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project'") == "$version_before" ]]
    status=$(curl -sS --max-time 15 -o "$dir/missing-reset.body" -w '%{http_code}' \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data '{"expectedRevision":1}' "$base$project_path/boards/reset-oracle-missing/reset")
    [[ $status == 404 ]]
    jq -e '.error=="board_not_found"' "$dir/missing-reset.body" >/dev/null
    curl -fsS --max-time 15 -o "$dir/custom-create.body" -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data '{"key":"reset-oracle-custom","name":"Reset Oracle Custom","description":null,"phases":[{"key":"todo","name":"Todo","kind":"resting"}]}' \
        "$base$project_path/boards"
    dump_state "$dir/before-custom-reset.tsv"
    status=$(curl -sS --max-time 15 -o "$dir/custom-reset.body" -w '%{http_code}' \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data '{"expectedRevision":1}' "$base$project_path/boards/reset-oracle-custom/reset")
    [[ $status == 409 ]]
    jq -e '.error=="not_code_board"' "$dir/custom-reset.body" >/dev/null
    dump_state "$dir/after-custom-reset.tsv"
    diff -u "$dir/before-custom-reset.tsv" "$dir/after-custom-reset.tsv"
    pg <<SQL
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES ('71000000-0000-4000-8000-0000000001e1','$org','$project','Open review card',now(),now());
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at)
VALUES ('72000000-0000-4000-8000-0000000001e1','$org','$project','71000000-0000-4000-8000-0000000001e1','review','["planning"]','[]','{}','local',now(),now());
SQL
    dump_state "$dir/before-review-create.tsv"
    status=$(curl -sS --max-time 15 -o "$dir/review-create.body" -w '%{http_code}' \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data '{"key":"review","name":"Review","description":null,"phases":[{"key":"todo","name":"Todo","kind":"resting"}]}' \
        "$base$project_path/boards")
    [[ $status == 409 ]]
    [[ $(pg -c "SELECT board FROM factory_board_items WHERE id='72000000-0000-4000-8000-0000000001e1'") == review ]]
    dump_state "$dir/after-review-create.tsv"
    diff -u "$dir/before-review-create.tsv" "$dir/after-review-create.tsv"
    pg -c "UPDATE factory_board_items SET stages='[\"done\"]', stage_history='[{\"stage\":\"review\"},{\"stage\":\"done\"}]' WHERE id='72000000-0000-4000-8000-0000000001e1'" >/dev/null
    status=$(curl -sS --max-time 15 -o "$dir/released-review-create.body" -w '%{http_code}' \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data '{"key":"review","name":"Review","description":null,"phases":[{"key":"todo","name":"Todo","kind":"resting"}]}' \
        "$base$project_path/boards")
    [[ $status == 201 ]]
    [[ $(pg -c "SELECT board FROM factory_board_items WHERE id='72000000-0000-4000-8000-0000000001e1'") == work ]]
    [[ $(pg -c "SELECT stage_history->0->>'stage' FROM factory_board_items WHERE id='72000000-0000-4000-8000-0000000001e1'") == pr-review ]]
    pg <<SQL
DELETE FROM factory_board_phases WHERE org_id='$org' AND factory_project_id='$project' AND board_key='review';
DELETE FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project' AND board_key='review';
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('74000000-0000-4000-8000-0000000001a1', '$org', '$project', 'review', 'Review', 0, 1,
        'factory', '2026-02-01T00:00:00Z', 'factory', '2026-02-01T00:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES ('74000000-0000-4000-8000-0000000001b0', '$org', '$project', 'review', 'intake', 0, 'Intake', 'resting', NULL, '["review","done","canceled"]', false, NULL),
       ('74000000-0000-4000-8000-0000000001b1', '$org', '$project', 'review', 'review', 1, 'Reviewing', 'working', NULL, '["intake","done","canceled"]', false, NULL),
       ('74000000-0000-4000-8000-0000000001b2', '$org', '$project', 'review', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('74000000-0000-4000-8000-0000000001b3', '$org', '$project', 'review', 'canceled', 3, 'Canceled', 'terminal', NULL, '[]', false, NULL);
SQL
    dump_state "$dir/seed-review-before.tsv"
    status=$(curl -sS --max-time 15 -o "$dir/seed-review-create.body" -w '%{http_code}' \
        -H 'Accept: application/json' -H 'Content-Type: application/json' \
        --data '{"key":"review","name":"Review","description":null,"phases":[{"key":"todo","name":"Todo","kind":"resting"}]}' \
        "$base$project_path/boards")
    [[ $status == 201 ]]
    jq -e '.board.key=="review" and .board.revision==2 and [.board.phases[].key]==["todo"]' "$dir/seed-review-create.body" >/dev/null
    [[ $(pg -c "SELECT id||','||revision||','||created_by FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project' AND board_key='review'") == 74000000-0000-4000-8000-0000000001a1,2,factory ]]
    dump_state "$dir/seed-review-after.tsv"
    stop_server
}
[[ -z $(pg -c "SELECT id FROM factory_projects WHERE id='$project'") ]] || {
    echo 'synthetic project id already exists; refusing to reuse state' >&2
    exit 1
}
project_owned=1
original_command="env HOME=$(printf '%q' "$ORIGINAL_HOME") MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix $(printf '%q' "$lab") run dev"
native_command=$(printf '%q' "$wrapper")
exercise_edges original-edges "$original_command"
exercise_edges native-edges "$native_command"
for artifact in identity.body after-identity.tsv before-rollback.tsv after-rollback.tsv before-occupied.tsv after-occupied.tsv rollback.body occupied.body modern.body missing-reset.body custom-reset.body review-create.body released-review-create.body seed-review-create.body seed-review-after.tsv; do
    cmp "$root/original-edges/$artifact" "$root/native-edges/$artifact"
done
cold_reset original-cold "$original_command"
cold_reset native-cold "$native_command"
for artifact in first.body repeat.body custom.body detail.body state.tsv; do
    cmp "$root/original-cold/$artifact" "$root/native-cold/$artifact"
done
# The recorder repeats inputs to find noise. Only run stable reads and refusals against the
# now-identical original/native fixture; successful writes were compared above, without masking.
"$recorder" app record "$root" --name board-reset --http --no-traps \
    --inputs "$source_dir/board-reset-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
dump_state "$root/after-record.tsv"
cmp "$root/native-cold/state.tsv" "$root/after-record.tsv"
report=$root/native-replay.json
"$recorder" app replay "$root" --build "$wrapper" --json >"$report" || { cat -- "$report"; exit 1; }
jq -e '.passed == 6 and .total == 6 and .fallback.names == []' "$report" || { cat -- "$report"; exit 1; }
dump_state "$root/native-state.tsv"
cmp "$root/native-cold/state.tsv" "$root/native-state.tsv"
printf 'PASS: Work reset exact live HTTP and database parity, cold seed, equal resets, original board identity and audit target, occupied phases and late rollback; 6 stable Rust Anything recordings, native PATH=/nonexistent. Replay directory: %s\n' "$root"
