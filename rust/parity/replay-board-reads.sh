#!/usr/bin/env bash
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
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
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
recording=$(mktemp -d "${TMPDIR:-/tmp}/boards-read-replay.XXXXXX")
printf 'Board recording: %s\n' "$recording"
base=http://127.0.0.1:4127
projects=$base/web/factory/projects
project_prefix=a1000000-0000-4000-8000-00000000000

reset_unseeded_projects() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
DELETE FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id IN ('a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012');
DELETE FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id IN ('a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012');
DELETE FROM factory_board_definition_versions WHERE org_id = 'local'
  AND factory_project_id IN ('a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012');
DELETE FROM factory_projects WHERE id IN ('a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012');
INSERT INTO factory_projects
SELECT (jsonb_populate_record(NULL::factory_projects,
    to_jsonb(p) || jsonb_build_object('id', ids.id, 'name', ids.name))).*
FROM factory_projects p
CROSS JOIN (VALUES ('a1000000-0000-4000-8000-000000000011', 'Unseeded Work'),
                   ('a1000000-0000-4000-8000-000000000012', 'Unseeded list')) AS ids(id, name)
WHERE p.id = 'a1000000-0000-4000-8000-000000000004';
COMMIT;
SQL
}
reset_unseeded_projects

reset_missing_target_project() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
DELETE FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000013';
DELETE FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000013';
DELETE FROM factory_board_definition_versions WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000013';
DELETE FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000013';
COMMIT;
SQL
}
reset_missing_target_project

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
INSERT INTO factory_skill_overrides
    (id, org_id, factory_project_id, skill_name, content, base_hash, kind, updated_by, updated_at)
VALUES ('7a000000-0000-4000-8000-000000000008', 'local', 'a1000000-0000-4000-8000-000000000003',
        'parity-created-runner', 'Run the local parity check.', 'fixture', 'created', 'local', '2026-02-03T10:00:00Z'),
       ('7a000000-0000-4000-8000-000000000009', 'local', 'a1000000-0000-4000-8000-000000000001',
        'parity-foreign-runner', 'This skill belongs to a different project.', 'fixture', 'created', 'local', '2026-02-03T10:00:00Z');
COMMIT;
SQL
PORT=4127 setsid env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev >"$recording/seed.log" 2>&1 &
server=$!
stop_server() { kill -TERM -- "-$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; }
trap stop_server EXIT
for ((attempt=0; attempt<600; attempt++)); do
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
    --data '{"key":"parity-custom","name":"Parity custom","description":null,"phases":[{"key":"intake","name":"Intake","kind":"resting","nextPhases":["build"]},{"key":"build","name":"Build","kind":"working","nextPhases":["check"],"runner":{"context":"work","skill":"parity-created-runner"},"autoStart":true,"autoStartWhen":{"operator":"AND","conditions":[{"operator":"OR","conditions":[{"field":"author.trusted","operator":"equals","value":true}]}]}},{"key":"check","name":"Check","kind":"working","nextPhases":["done"],"runner":{"context":"work"},"exitTool":{"id":"submit_fixture","autoApprove":true,"autoApproveWhen":{"operator":"AND","conditions":[{"field":"item.trusted","operator":"equals","value":true},{"field":"item.pullRequest","operator":"not_exists"}]}}},{"key":"done","name":"Done","kind":"terminal"}]}' \
    "$projects/${project_prefix}3/boards" | jq -e '.board.problems == [] and
    .board.phases[1].autoStartWhen.conditions[0].conditions[0].field == "item.trusted"'
stop_server
trap - EXIT

psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
DELETE FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000004' AND board_key = 'work';
DELETE FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000004' AND board_key = 'work';
UPDATE factory_board_phases SET runner = '{"context":"work","skill":"parity-foreign-runner"}'
WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000003'
  AND board_key = 'parity-custom' AND phase_key = 'check';
DELETE FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000003' AND board_key LIKE 'parity-bad-%';
DELETE FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000003' AND board_key LIKE 'parity-bad-%';
UPDATE factory_board_phases SET next_phases = '["triage"]'::jsonb
WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000001'
  AND board_key = 'work' AND phase_key = 'intake';
INSERT INTO factory_projects
SELECT (jsonb_populate_record(NULL::factory_projects,
    to_jsonb(p) || jsonb_build_object('id', 'a1000000-0000-4000-8000-000000000013',
                                      'name', 'Missing Work target'))).*
FROM factory_projects p WHERE p.id = 'a1000000-0000-4000-8000-000000000001';
INSERT INTO factory_board_definition_versions
    (id, org_id, factory_project_id, version, updated_at, seeded_boards, applied_migrations)
SELECT gen_random_uuid(), org_id, 'a1000000-0000-4000-8000-000000000013', version,
       updated_at, seeded_boards, applied_migrations
FROM factory_board_definition_versions WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000001';
INSERT INTO factory_boards
    (id, org_id, factory_project_id, board_key, name, description, position, revision,
     created_by, created_at, updated_by, updated_at)
SELECT gen_random_uuid(), org_id, 'a1000000-0000-4000-8000-000000000013', board_key, name,
       description, position, revision, created_by, created_at, updated_by, updated_at
FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000001';
INSERT INTO factory_board_phases
    (id, org_id, factory_project_id, board_key, phase_key, position, name, description,
     kind, runner, next_phases, auto_start, auto_start_when, exit_tool, tools, outcomes)
SELECT gen_random_uuid(), org_id, 'a1000000-0000-4000-8000-000000000013', board_key,
       phase_key, position, name, description, kind, runner,
       CASE WHEN phase_key = 'intake' AND board_key = 'work'
            THEN '["missing"]'::jsonb ELSE next_phases END,
       auto_start, auto_start_when, exit_tool, tools, outcomes
FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000001';
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('b3300000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-empty', 'Empty fixture', 1, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-name', '', 2, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-initial', 'Working initial fixture', 3, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-context', 'Bad context fixture', 4, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent', 'Bad agent fixture', 5, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000006', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-tool', 'Bad tool fixture', 6, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000007', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model', 'Bad model fixture', 7, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000008', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model-agent', 'Bad model agent fixture', 8, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000009', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent-name', 'Bad agent name fixture', 9, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES ('b3300000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-name', 'intake', 0, 'Intake', 'resting', NULL, '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000012', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-name', 'done', 1, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000013', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-initial', 'start', 0, 'Start', 'working', '{"context":"work"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000014', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-initial', 'done', 1, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000015', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-context', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000016', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-context', 'build', 1, 'Build', 'working', '{"context":"nope"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000017', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-context', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000021', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000022', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent', 'build', 1, 'Build', 'working', '{"agentId":7}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000023', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000031', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-tool', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000032', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-tool', 'build', 1, 'Build', 'working', '{"context":"work"}', '["done"]', false, '["factory_review_source", 7]'),
       ('b3300000-0000-4000-8000-000000000033', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-tool', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000041', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000042', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model', 'build', 1, 'Build', 'working', '{"agentId":"code-agent","model":"gpt-5"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000043', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000044', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model-agent', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000045', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model-agent', 'build', 1, 'Build', 'working', '{"agentId":"other-agent","model":"gpt-5"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000046', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model-agent', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000047', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent-name', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000048', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent-name', 'build', 1, 'Build', 'working', '{"agentId":"Bad Agent!"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000049', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent-name', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL);
COMMIT;
SQL
"$recorder" app record "$recording" --name boards-read --http --no-traps \
    --inputs "$source_dir/board-reads-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 120 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
for case_name in board-detail-work-missing-target boards-list-work-missing-target; do
    body="$recording/rust/app-cases/http/$case_name.body"
    jq -c --arg name "$case_name" '{case:$name, status:200, body:(if .boards then {boards:[.boards[]|{id,source,problems,phaseIds:(.phases|map(.id))}],problems} else {board:{key:.board.key,source:.board.source,problems:.board.problems,phaseKeys:(.board.phases|map(.key))}} end)}' "$body"
done
reset_unseeded_projects
"$recorder" app replay "$recording"
report=$recording/replay.json
reset_unseeded_projects
"$recorder" app replay "$recording" --build "$candidate" --json > "$report" || {
    cat -- "$report"
    exit 1
}
cat -- "$report"
jq -e '.passed == 31 and .total == 31 and .fallback.cases == 0 and (.fallback.names | length) == 0' "$report"
jq -e '.board.key == "work" and .board.source == "builtin" and (.board.problems | length) > 0' \
    "$recording/rust/app-cases/http/board-detail-work-with-problems.body"
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -c \
    "UPDATE factory_board_phases SET next_phases = '[\"triage\",\"planning\",\"pr-review\",\"done\",\"canceled\"]'::jsonb WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000001' AND board_key = 'work' AND phase_key = 'intake'"
reset_missing_target_project
