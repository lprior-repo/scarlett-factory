#!/usr/bin/env bash
# Run in the network-isolated lab with the project fixture loaded. Check refusals in one
# recording, then exercise a real delete through the same front door with a warm catalog.
set -euo pipefail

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
base=
project=a1000000-0000-4000-8000-000000000001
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
    start_server seed 4127 npm --prefix "$lab" run dev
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
VALUES ('71000000-0000-4000-8000-000000000101', 'local', 'a1000000-0000-4000-8000-000000000001',
        'Board delete occupied fixture', '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z')
ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                                stage_history, sessions, created_by, created_at, updated_at)
VALUES ('72000000-0000-4000-8000-000000000101', 'local', 'a1000000-0000-4000-8000-000000000001',
        '71000000-0000-4000-8000-000000000101', 'custom-occupied', '["open"]', '[]', '{}', 'local',
        '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');
COMMIT;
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
dump_state "$root/before.tsv"
"$recorder" app record "$root" --name board-delete --http --no-traps \
    --inputs "$source_dir/board-delete-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 30 -- npm --prefix "$lab" run dev
"$recorder" app replay "$root"
dump_state "$root/original.tsv"
diff -u "$root/before.tsv" "$root/original.tsv"

export SCARLETT_PARITY_COLD_BOARD_DELETES=yes
report=$root/replay.json
"$recorder" app replay "$root" --build "$candidate" --json > "$report" || {
    cat -- "$report"
    exit 1
}
jq -e '.passed == 16 and .total == 16 and
    .fallback.names == ["board-delete-review-board-delegated"]' "$report" || {
    cat -- "$report"
    exit 1
}
dump_state "$root/candidate.tsv"
diff -u "$root/before.tsv" "$root/candidate.tsv"

# A successful mutation must still update the original's live cache, as well as the database.
audit_count() {
    sql -c "SELECT count(*) FROM audit_events WHERE org_id = 'local' AND factory_project_id = '$project'"
}
audit_before=$(audit_count)
version_before=$(sql -c "SELECT version FROM factory_board_definition_versions WHERE org_id = 'local' AND factory_project_id = '$project'")
start_server native 4128 "$candidate"
curl -fsS --max-time 10 "$base$project_path/boards" |
    jq -e '[.boards[].id] | index("custom-empty") != null'
status=$(curl -fsS --max-time 10 "${headers[@]}" -X DELETE -o "$root/success.body" \
    -w '%{http_code}' "$base$project_path/boards/custom-empty?expectedRevision=1")
[[ $status == 204 && ! -s $root/success.body ]]
curl -fsS --max-time 10 "$base$project_path/boards" |
    jq -e '[.boards[].id] | sort == ["custom-occupied", "work"]'
stop_server
[[ $(( $(audit_count) - audit_before )) == 3 ]]
awk -v path="$project_path/boards/custom-empty?expectedRevision=1" '
    index($0, "DELETE") && index($0, path) { found = 1 }
    END { exit !found }
' "$root/native.journal"
sql <<SQL | grep -x t
SELECT NOT EXISTS (SELECT 1 FROM factory_boards
         WHERE org_id = 'local' AND factory_project_id = '$project' AND board_key = 'custom-empty')
   AND NOT EXISTS (SELECT 1 FROM factory_board_phases
         WHERE org_id = 'local' AND factory_project_id = '$project' AND board_key = 'custom-empty')
   AND NOT EXISTS (SELECT 1 FROM factory_intake_routes
         WHERE org_id = 'local' AND factory_project_id = '$project' AND board_key = 'custom-empty')
   AND EXISTS (SELECT 1 FROM factory_intake_routes
         WHERE org_id = 'local' AND factory_project_id = '$project' AND board_key = 'custom-occupied')
   AND (SELECT NOT (intake_order::jsonb ? 'custom-empty') FROM factory_intake_route_locks
         WHERE org_id = 'local' AND factory_project_id = '$project')
   AND (SELECT version <> '$version_before' FROM factory_board_definition_versions
         WHERE org_id = 'local' AND factory_project_id = '$project');
SQL
printf 'Board refusals matched without writes; the delegated delete updated storage, audit and catalog.\n'
