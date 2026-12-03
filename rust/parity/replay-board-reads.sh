#!/usr/bin/env bash
# Run inside the network-isolated lab after PostgreSQL starts and project-storage-fixtures.sql loads.
set -euo pipefail

if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The board replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the board replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/boards-read-replay.XXXXXX")
printf 'Board recording: %s\n' "$recording"
base=http://127.0.0.1:4127
projects=$base/web/factory/projects
project_prefix=a1000000-0000-4000-8000-00000000000

psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('71000000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000002',
        'Legacy Review fixture', '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                                stage_history, sessions, created_by, created_at, updated_at)
VALUES ('72000000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000002',
        '71000000-0000-4000-8000-000000000005', 'review', '["review"]', '[]', '{}', 'local',
        '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');
COMMIT;
SQL
PORT=4127 setsid npm --prefix "$lab" run dev >"$recording/seed.log" 2>&1 &
server=$!
stop_server() { kill -TERM -- "-$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; }
trap stop_server EXIT
for ((attempt=0; attempt<100; attempt++)); do
    if curl -fsS --max-time 2 "$base/health" >/dev/null 2>&1; then break; fi
    kill -0 "$server" || { cat "$recording/seed.log" >&2; exit 1; }
    sleep 0.2
done
for suffix in 1 2 3 4; do
    curl -fsS --max-time 10 "$projects/$project_prefix$suffix/boards" > "$recording/seed-$suffix.json"
done
jq -e '[.boards[].id] == ["work"]' "$recording/seed-1.json"
jq -e 'any(.boards[]; .id == "review")' "$recording/seed-2.json"
curl -fsS --max-time 10 -H 'Content-Type: application/json' \
    --data '{"key":"parity-custom","name":"Parity custom","description":null,"phases":[{"key":"open","name":"Open","kind":"resting"},{"key":"done","name":"Done","kind":"terminal"}]}' \
    "$projects/${project_prefix}3/boards" | jq -e '.board.key == "parity-custom"'
stop_server
trap - EXIT

# The seeded marker remains, so a restart will not restore this missing definition.
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
DELETE FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000004' AND board_key = 'work';
DELETE FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000004' AND board_key = 'work';
COMMIT;
SQL
"$recorder" app record "$recording" --name boards-read --http --no-traps \
    --inputs "$source_dir/board-reads-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 30 -- npm --prefix "$lab" run dev
"$recorder" app replay "$recording"
report=$recording/replay.json
"$recorder" app replay "$recording" --build "$candidate" --json > "$report" || {
    cat -- "$report"
    exit 1
}
cat -- "$report"
jq -e '.passed == 11 and .total == 11 and (.fallback.names | sort) == ([
    "boards-list-uppercase-project-id", "boards-list-review-board-in-use-delegated",
    "boards-list-stored-custom-board-delegated", "boards-list-missing-work-delegated",
    "board-detail-custom-delegated"] | sort)' "$report"
