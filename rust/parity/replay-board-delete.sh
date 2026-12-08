#!/usr/bin/env bash
# Record comparison-mode refusals, then compare original and Rust-only removal in the isolated lab.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)

if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The board delete replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the board delete replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
root=$(mktemp -d "$lab/board-delete-replay.XXXXXX")
printf 'Board delete recording: %s\n' "$root"
wrapper=$root/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$wrapper"
chmod +x "$wrapper"
base=
project=a5100000-0000-4000-8000-000000000001
orphan_project=a5100000-0000-4000-8000-000000000002
project_path=/web/factory/projects/$project
headers=(-H 'User-Agent: scarlett-parity-board-delete' -H 'Accept: application/json')
server=

start_server() {
    local label=$1 port=$2
    shift 2
    base=http://127.0.0.1:$port
    PORT=$port RUST_ANYTHING_FALLBACK_JOURNAL="$root/$label.journal" \
        setsid "$@" >"$root/$label.log" 2>&1 &
    server=$!
    for ((attempt=0; attempt<100; attempt++)); do
        if curl -fsS --max-time 2 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$server" || break
        sleep 0.2
    done
    cat -- "$root/$label.log" >&2
    return 1
}

stop_server() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
trap stop_server EXIT

# Seed both definitions and the intake lock through the original API. Insert a card
# after stopping it so subsequent processes read the occupied board from storage.
seed_state() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/board-delete-fixtures.sql"
    start_server seed 4127 env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
    local project_url=$base$project_path key route name board order
    curl -fsS --max-time 10 "${headers[@]}" "$project_url/boards" >/dev/null
    curl -fsS --max-time 10 "${headers[@]}" "$project_url/intake-routes" >/dev/null
    for key in custom-empty custom-occupied; do
        curl -fsS --max-time 10 "${headers[@]}" -H 'Content-Type: application/json' \
            --data "{\"key\":\"$key\",\"name\":\"$key\",\"description\":null,\"phases\":[{\"key\":\"open\",\"name\":\"Open\",\"kind\":\"resting\"},{\"key\":\"done\",\"name\":\"Done\",\"kind\":\"terminal\"}]}" \
            "$project_url/boards" >/dev/null
    done
    for route in "empty-a custom-empty" "empty-b custom-empty" "occupied-a custom-occupied"; do
        read -r name board <<<"$route"
        curl -fsS --max-time 10 "${headers[@]}" -H 'Content-Type: application/json' \
            --data "{\"name\":\"$name\",\"enabled\":true,\"when\":null,\"target\":{\"boardKey\":\"$board\"},\"on\":[\"work_item.opened\"]}" \
            "$project_url/intake-routes" >/dev/null
    done
    order=$(curl -fsS --max-time 10 "${headers[@]}" "$project_url/boards" | jq -c '{boardKeys: [.boards[].id]}')
    curl -fsS --max-time 10 "${headers[@]}" -X PUT -H 'Content-Type: application/json' \
        --data "$order" "$project_url/intake-order" >/dev/null
    stop_server
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('71000000-0000-4000-8000-000000000101', 'local', 'a5100000-0000-4000-8000-000000000001',
        'Board delete occupied fixture', '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z')
ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                                stage_history, sessions, created_by, created_at, updated_at)
VALUES ('72000000-0000-4000-8000-000000000101', 'local', 'a5100000-0000-4000-8000-000000000001',
        '71000000-0000-4000-8000-000000000101', 'custom-occupied', '["open"]', '[]', '{}', 'local',
        '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');
COMMIT;
SQL
}

# A second project keeps the orphan out of the first project's census. The original's
# Cards.findMany throws on the orphaned board item, so DELETE answers 500 before any write.
seed_orphan() {
    start_server seed-orphan 4127 env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
    local project_url=$base/web/factory/projects/$orphan_project
    curl -fsS --max-time 10 "${headers[@]}" "$project_url/boards" >/dev/null
    curl -fsS --max-time 10 "${headers[@]}" "$project_url/intake-routes" >/dev/null
    curl -fsS --max-time 10 "${headers[@]}" -H 'Content-Type: application/json' \
        --data '{"key":"custom-orphan","name":"custom-orphan","description":null,"phases":[{"key":"open","name":"Open","kind":"resting"},{"key":"done","name":"Done","kind":"terminal"}]}' \
        "$project_url/boards" >/dev/null
    stop_server
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<SQL
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                                stage_history, sessions, created_by, created_at, updated_at)
VALUES ('72000000-0000-4000-8000-000000000201', 'local', '$orphan_project',
        '71000000-0000-4000-8000-000000000299', 'custom-orphan', '["open"]', '[]', '{}', 'local',
        '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');
SQL
}

sql() {
    psql "$DATABASE_URL" -XAtq -F $'\t' -v ON_ERROR_STOP=1 "$@"
}

dump_state() {
    sql >"$1" <<SQL
SELECT 'board', to_jsonb(t) FROM factory_boards t
  WHERE org_id = 'local' AND factory_project_id = '$project' ORDER BY board_key;
SELECT 'phase', to_jsonb(t) FROM factory_board_phases t
  WHERE org_id = 'local' AND factory_project_id = '$project' ORDER BY board_key, position;
SELECT 'route', to_jsonb(t) FROM factory_intake_routes t
  WHERE org_id = 'local' AND factory_project_id = '$project' ORDER BY id;
SELECT 'lock', to_jsonb(t) FROM factory_intake_route_locks t
  WHERE org_id = 'local' AND factory_project_id = '$project';
SELECT 'version', to_jsonb(t) FROM factory_board_definition_versions t
  WHERE org_id = 'local' AND factory_project_id = '$project';
SELECT 'audit', to_jsonb(t) FROM audit_events t
  WHERE org_id = 'local' AND factory_project_id = '$project' ORDER BY occurred_at, id;
SQL
}

seed_state
seed_orphan
dump_state "$root/before.tsv"
"$recorder" app record "$root" --name board-delete --http --no-traps \
    --inputs "$source_dir/board-delete-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 120 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$root"
dump_state "$root/original.tsv"
diff -u "$root/before.tsv" "$root/original.tsv"

report=$root/replay.json
"$recorder" app replay "$root" --build "$candidate" --json > "$report" || {
    cat -- "$report"
    exit 1
}
jq -e '.passed == 18 and .total == 18 and
    .fallback.names == []' "$report" || {
    cat -- "$report"
    exit 1
}
dump_state "$root/candidate.tsv"
diff -u "$root/before.tsv" "$root/candidate.tsv"

sql <<'SQL'
CREATE FUNCTION fail_delete_version_fixture() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.org_id = 'local' AND NEW.factory_project_id = 'a5100000-0000-4000-8000-000000000001' THEN
    RAISE EXCEPTION 'board-delete parity rollback fixture';
  END IF;
  RETURN NEW;
END
$$;
SQL

exercise_delete() {
    local label=$1 mode=$2
    shift 2
    local dir=$root/$label url status version first second ids
    mkdir "$dir"
    seed_state
    sql -c "DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$project'
        AND action IN ('factory.board.deleted','factory.intake_route.deleted')
        AND targets->0->>'name' IN ('custom-empty','empty-a','empty-b')"
    version=$(sql -c "SELECT version FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project'")
    ids=$(sql -c "SELECT jsonb_object_agg(name, id) FROM factory_intake_routes
        WHERE org_id='local' AND factory_project_id='$project' AND board_key='custom-empty'")
    start_server "$label" 4128 "$@"
    url=$base$project_path/boards/custom-empty
    curl -fsS --max-time 10 "${headers[@]}" "$base$project_path/boards" |
        jq -e '[.boards[].id] | index("custom-empty") != null'
    if [[ $mode == explicit ]]; then
        dump_state "$dir/before-rollback"
        sql -c 'CREATE TRIGGER fail_delete_version_fixture BEFORE UPDATE ON factory_board_definition_versions
            FOR EACH ROW EXECUTE FUNCTION fail_delete_version_fixture()'
        status=$(curl -sS --max-time 10 "${headers[@]}" -X DELETE -o "$dir/rollback.body" \
            -w '%{http_code}' "$url?expectedRevision=1")
        [[ $status == 500 ]]
        sql -c 'DROP TRIGGER fail_delete_version_fixture ON factory_board_definition_versions'
        dump_state "$dir/after-rollback"
        diff -u "$dir/before-rollback" "$dir/after-rollback"
    else
        sql <<SQL
DELETE FROM factory_intake_routes WHERE org_id='local' AND factory_project_id='$project' AND board_key='work';
UPDATE factory_intake_route_locks
  SET seeded_defaults='[]', intake_order_origin=NULL, intake_order='["custom-empty","custom-occupied","work"]'
  WHERE org_id='local' AND factory_project_id='$project';
SQL
        status=$(curl -sS --max-time 10 "${headers[@]}" -X DELETE -o "$dir/stale.body" \
            -w '%{http_code}' "$url?expectedRevision=2")
        [[ $status == 409 ]]
        [[ $(sql -c "SELECT jsonb_array_length(seeded_defaults) FROM factory_intake_route_locks
            WHERE org_id='local' AND factory_project_id='$project'") == 13 ]]
        [[ $(sql -c "SELECT version FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project'") == "$version" ]]
    fi
    curl -sS --max-time 10 "${headers[@]}" -X DELETE -o "$dir/malformed-a.body" \
        -w '%{http_code}' "$url?expectedRevision=%zz" >"$dir/malformed-a.status"
    curl -sS --max-time 10 "${headers[@]}" -X DELETE -o "$dir/malformed-b.body" \
        -w '%{http_code}' "$url?expectedRevision=1%" >"$dir/malformed-b.status"
    if [[ $mode == explicit ]]; then
        curl -sS --max-time 10 "${headers[@]}" -X DELETE -o "$dir/race-a.body" \
            -w '%{http_code}' "$url?expectedRevision=1" >"$dir/race-a.status" & first=$!
        curl -sS --max-time 10 "${headers[@]}" -X DELETE -o "$dir/race-b.body" \
            -w '%{http_code}' "$url?expectedRevision=1" >"$dir/race-b.status" & second=$!
        wait "$first"
        wait "$second"
        [[ $(printf '%s\n' "$( <"$dir/race-a.status")" "$( <"$dir/race-b.status")" | sort) == $'204\n404' ]]
        if [[ $( <"$dir/race-a.status") == 204 ]]; then
            [[ ! -s $dir/race-a.body ]]
        else
            [[ ! -s $dir/race-b.body ]]
        fi
    else
        status=$(curl -sS --max-time 10 "${headers[@]}" -X DELETE -o "$dir/success.body" \
            -w '%{http_code}' "$url?expectedRevision=1")
        [[ $status == 204 && ! -s $dir/success.body ]]
    fi

    sql <<SQL >"$dir/effects.tsv"
SELECT 'version', version <> '$version' FROM factory_board_definition_versions
  WHERE org_id='local' AND factory_project_id='$project';
SELECT 'board', board_key, revision, position FROM factory_boards
  WHERE org_id='local' AND factory_project_id='$project' ORDER BY board_key;
SELECT 'phase', board_key, phase_key, position FROM factory_board_phases
  WHERE org_id='local' AND factory_project_id='$project' ORDER BY board_key, position;
SELECT 'route', name, board_key, position, revision FROM factory_intake_routes
  WHERE org_id='local' AND factory_project_id='$project' ORDER BY position, name;
SELECT 'lock', intake_order, intake_order_origin, seeded_defaults FROM factory_intake_route_locks
  WHERE org_id='local' AND factory_project_id='$project';
SELECT 'audit', action, actor_id, actor_type, targets->0->>'name', metadata, context,
       CASE WHEN action='factory.board.deleted' THEN targets->0->>'id'
         ELSE ((targets->0->>'id') = ('$ids'::jsonb ->> (targets->0->>'name')))::text END
  FROM audit_events WHERE org_id='local' AND factory_project_id='$project'
    AND action IN ('factory.board.deleted','factory.intake_route.deleted')
  ORDER BY action, targets->0->>'name';
SQL
    grep -Fx $'version\tt' "$dir/effects.tsv"
    [[ $(grep -c '^audit' "$dir/effects.tsv") == 3 ]]
    [[ $(grep -Ec $'^audit\tfactory.intake_route.deleted\t.*\ttrue$' "$dir/effects.tsv") == 2 ]]
    if [[ $mode == explicit ]]; then
        grep -E '^lock[[:space:]].*"custom-occupied".*[[:space:]]explicit[[:space:]]' "$dir/effects.tsv"
    else
        grep -E $'^lock\t\t\t\\[' "$dir/effects.tsv"
    fi
    if grep -E $'^(board|phase)\tcustom-empty\t|^route\t(empty-a|empty-b)\t|^lock.*"custom-empty"' "$dir/effects.tsv"; then
        return 1
    fi
    grep -E $'^route\toccupied-a\tcustom-occupied\t' "$dir/effects.tsv"
    curl -fsS --max-time 10 "${headers[@]}" "$base$project_path/boards" >"$dir/catalog.body"
    jq -e '[.boards[].id] | sort == ["custom-occupied", "work"]' "$dir/catalog.body"
    status=$(curl -sS --max-time 10 "${headers[@]}" -o "$dir/detail.body" -w '%{http_code}' "$url")
    [[ $status == 404 ]]
    stop_server
}

for mode in explicit cold-derived; do
    exercise_delete "original-$mode" "$mode" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
    exercise_delete "native-$mode" "$mode" "$wrapper"
    [[ ! -s $root/native-$mode.journal ]]
    for artifact in effects.tsv catalog.body detail.body malformed-a.status malformed-a.body malformed-b.status malformed-b.body; do
        cmp "$root/original-$mode/$artifact" "$root/native-$mode/$artifact"
    done
done
cmp "$root/original-explicit/rollback.body" "$root/native-explicit/rollback.body"
cmp "$root/original-cold-derived/stale.body" "$root/native-cold-derived/stale.body"
printf 'PASS: board delete refusals, cascade, explicit and derived order, cold stale seed, concurrent delete, audit and rollback; successful Rust deletions ran without Node\n'
