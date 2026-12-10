-- After project-storage-fixtures.sql, in the disposable Factory recording database.
-- One project with a stored custom board "qa" (not Work or Review). Phase roles come from the
-- stored phase runners, and card stage history records the moves that decide overtaken.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-stored-board-decisions-%';
DELETE FROM factory_board_items WHERE factory_project_id = 'b2000000-0000-4000-8000-000000000001';
DELETE FROM factory_work_items WHERE factory_project_id = 'b2000000-0000-4000-8000-000000000001';
DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = 'b2000000-0000-4000-8000-000000000001';
DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id = 'b2000000-0000-4000-8000-000000000001';
DELETE FROM factory_projects WHERE id = 'b2000000-0000-4000-8000-000000000001';
INSERT INTO factory_projects (id, org_id, created_by, name, auto_run_enabled, self_review_enabled, created_at, updated_at)
VALUES ('b2000000-0000-4000-8000-000000000001', 'local', 'local', 'Stored board decisions', false, true,
        '2026-03-01T00:00:00Z', '2026-03-01T00:00:00Z');
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('b2000000-0000-4000-8000-000000000011', 'local', 'b2000000-0000-4000-8000-000000000001', 'qa', 'QA stored board', 0, 1,
        'local', '2026-03-01T00:00:00Z', 'local', '2026-03-01T00:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES
 ('b2000000-0000-4000-8000-000000000021', 'local', 'b2000000-0000-4000-8000-000000000001', 'qa', 'todo', 0, 'To do', 'resting', NULL, '["doing"]', false, NULL),
 ('b2000000-0000-4000-8000-000000000022', 'local', 'b2000000-0000-4000-8000-000000000001', 'qa', 'doing', 1, 'Doing', 'working', '{"context":"qa"}', '["done"]', false, NULL),
 ('b2000000-0000-4000-8000-000000000023', 'local', 'b2000000-0000-4000-8000-000000000001', 'qa', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL);
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES
 ('b2100000-0000-4000-8000-000000000001', 'local', 'b2000000-0000-4000-8000-000000000001', 'Stored card moved past QA', '2026-03-01T00:00:01Z', '2026-03-01T00:00:01Z'),
 ('b2100000-0000-4000-8000-000000000002', 'local', 'b2000000-0000-4000-8000-000000000001', 'Stored card still in QA', '2026-03-01T00:00:02Z', '2026-03-01T00:00:02Z');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at, parent_board_item_id)
VALUES
 ('b2100000-0000-4000-8000-000000000001', 'local', 'b2000000-0000-4000-8000-000000000001', 'b2100000-0000-4000-8000-000000000001', 'qa', '["done"]',
  '[{"stage":"todo","enteredAt":"2026-03-01T00:00:00.000Z","exitedAt":"2026-03-02T00:00:00.000Z","by":"local"},{"stage":"doing","enteredAt":"2026-03-02T00:00:00.000Z","exitedAt":"2026-03-03T00:00:00.000Z","by":"local"},{"stage":"done","enteredAt":"2026-03-03T00:00:00.000Z","by":"local"}]',
  '{}', 'local', '2026-03-01T00:00:01Z', '2026-03-03T00:00:00Z', NULL),
 ('b2100000-0000-4000-8000-000000000002', 'local', 'b2000000-0000-4000-8000-000000000001', 'b2100000-0000-4000-8000-000000000002', 'qa', '["doing"]',
  '[{"stage":"todo","enteredAt":"2026-03-01T00:00:00.000Z","exitedAt":"2026-03-02T00:00:00.000Z","by":"local"},{"stage":"doing","enteredAt":"2026-03-02T00:00:00.000Z","by":"local"}]',
  '{}', 'local', '2026-03-01T00:00:02Z', '2026-03-02T00:00:00Z', NULL);
INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
    decision, status, attempts, failure_occurrence, failure_code, last_error, available_at,
    created_at, updated_at, completed_at
)
VALUES
 ('b2300000-0000-4000-8000-000000000001', 'local', 'b2000000-0000-4000-8000-000000000001', 'parity-stored-board-eval-1',
  'b2100000-0000-4000-8000-000000000001', 'parity-stored-board-decisions-1', '[]',
  '{"type":"invokeSkill","role":"qa","skillName":"factory-qa"}', 'failed', 2, 3, 'run_failed', NULL,
  '2099-01-01T00:00:00Z', '2026-03-01T12:00:00Z', '2026-03-01T12:00:00Z', NULL),
 ('b2300000-0000-4000-8000-000000000002', 'local', 'b2000000-0000-4000-8000-000000000001', 'parity-stored-board-eval-2',
  'b2100000-0000-4000-8000-000000000002', 'parity-stored-board-decisions-2', '[]',
  '{"type":"invokeSkill","role":"qa","skillName":"factory-qa"}', 'failed', 1, 1, 'run_failed', NULL,
  '2099-01-01T00:00:00Z', '2026-03-02T12:00:00Z', '2026-03-02T12:00:00Z', NULL);
COMMIT;
