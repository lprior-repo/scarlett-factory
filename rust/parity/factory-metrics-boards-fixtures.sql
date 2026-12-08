-- Only for the isolated, vendor-initialized Scarlett replay database.
-- A custom `oracle` board (resting, working, and two terminal phases) and cards on it, priced by
-- boardPhaseOutcomes per card. Cards on the uninstalled `ghost` board and at a stage the board does
-- not declare fall through to Pipeline. The pre-window run keeps every window start exact.
BEGIN;
DELETE FROM factory_board_items WHERE factory_project_id = 'e4400000-0000-4000-8000-000000000001';
DELETE FROM factory_work_item_sources WHERE factory_project_id = 'e4400000-0000-4000-8000-000000000001';
DELETE FROM factory_work_items WHERE factory_project_id = 'e4400000-0000-4000-8000-000000000001';
DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = 'e4400000-0000-4000-8000-000000000001';
DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id = 'e4400000-0000-4000-8000-000000000001';
DELETE FROM factory_projects WHERE id = 'e4400000-0000-4000-8000-000000000001';
INSERT INTO factory_projects (id, org_id, created_by, name, auto_run_enabled, self_review_enabled, created_at, updated_at)
VALUES ('e4400000-0000-4000-8000-000000000001', 'local', 'local', 'Metrics custom board oracle', false, true,
        '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('e4400000-0000-4000-8000-000000000011', 'local', 'e4400000-0000-4000-8000-000000000001', 'oracle', 'Oracle metrics board', 0, 1,
        'local', '2026-01-01T00:00:00Z', 'local', '2026-01-01T00:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES
 ('e4400000-0000-4000-8000-000000000021', 'local', 'e4400000-0000-4000-8000-000000000001', 'oracle', 'todo', 0, 'To do', 'resting', NULL, '["doing"]', false, NULL),
 ('e4400000-0000-4000-8000-000000000022', 'local', 'e4400000-0000-4000-8000-000000000001', 'oracle', 'doing', 1, 'Doing', 'working', NULL, '["done","dropped"]', false, NULL),
 ('e4400000-0000-4000-8000-000000000023', 'local', 'e4400000-0000-4000-8000-000000000001', 'oracle', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
 ('e4400000-0000-4000-8000-000000000024', 'local', 'e4400000-0000-4000-8000-000000000001', 'oracle', 'dropped', 3, 'Dropped', 'terminal', NULL, '[]', false, NULL);
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, description, created_at, updated_at)
VALUES
 ('73000000-0000-4000-8000-0000000000a1', 'local', 'e4400000-0000-4000-8000-000000000001', 'Oracle completed', '', '2026-01-02 00:00:00+00', '2026-01-09 00:00:00+00'),
 ('73000000-0000-4000-8000-0000000000a2', 'local', 'e4400000-0000-4000-8000-000000000001', 'Oracle dropped', '', '2026-01-03 00:00:00+00', '2026-01-07 00:00:00+00'),
 ('73000000-0000-4000-8000-0000000000a3', 'local', 'e4400000-0000-4000-8000-000000000001', 'Oracle in flight', '', '2026-01-06 00:00:00+00', '2026-01-10 00:00:00+00'),
 ('73000000-0000-4000-8000-0000000000a4', 'local', 'e4400000-0000-4000-8000-000000000001', 'Oracle queued', '', '2026-01-12 00:00:00+00', '2026-01-12 00:00:00+00'),
 ('73000000-0000-4000-8000-0000000000a5', 'local', 'e4400000-0000-4000-8000-000000000001', 'Oracle undeclared stage', '', '2026-01-13 00:00:00+00', '2026-01-15 00:00:00+00'),
 ('73000000-0000-4000-8000-0000000000a6', 'local', 'e4400000-0000-4000-8000-000000000001', 'Ghost board card', '', '2026-01-11 00:00:00+00', '2026-01-11 00:00:00+00'),
 ('73000000-0000-4000-8000-0000000000a7', 'local', 'e4400000-0000-4000-8000-000000000001', 'Work board card', '', '2026-01-02 00:00:00+00', '2026-01-08 00:00:00+00'),
 ('73000000-0000-4000-8000-0000000000a8', 'local', 'e4400000-0000-4000-8000-000000000001', 'Oracle without factory run', '', '2026-01-14 00:00:00+00', '2026-01-14 00:00:00+00'),
 ('73000000-0000-4000-8000-0000000000a9', 'local', 'e4400000-0000-4000-8000-000000000001', 'Pre-window factory run', '', '2024-06-15 00:00:00+00', '2024-06-15 00:00:00+00');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
  sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
VALUES
 ('74000000-0000-4000-8000-0000000000a1', 'local', 'e4400000-0000-4000-8000-000000000001', '73000000-0000-4000-8000-0000000000a1', 'oracle', '["done"]',
  '[{"stage":"todo","enteredAt":"2026-01-02T00:00:00.000Z","exitedAt":"2026-01-04T00:00:00.000Z","exitedBy":"local"},{"stage":"doing","enteredAt":"2026-01-04T00:00:00.000Z","exitedAt":"2026-01-09T00:00:00.000Z","exitedBy":"local"},{"stage":"done","enteredAt":"2026-01-09T00:00:00.000Z","by":"local"}]',
  '{"planning":{"sessionId":"metrics-board-a1","branch":"board-a1","threadId":"thread-a1","startedBy":"local"}}',
  '{}', 1, 'local', '2026-01-02 00:00:00+00', '2026-01-09 00:00:00+00', '2026-01-09 00:00:00+00'),
 ('74000000-0000-4000-8000-0000000000a2', 'local', 'e4400000-0000-4000-8000-000000000001', '73000000-0000-4000-8000-0000000000a2', 'oracle', '["dropped"]',
  '[{"stage":"todo","enteredAt":"2026-01-03T00:00:00.000Z","exitedAt":"2026-01-05T00:00:00.000Z","exitedBy":"local"},{"stage":"doing","enteredAt":"2026-01-05T00:00:00.000Z","exitedAt":"2026-01-07T00:00:00.000Z","exitedBy":"local"},{"stage":"dropped","enteredAt":"2026-01-07T00:00:00.000Z","by":"local"}]',
  '{"planning":{"sessionId":"metrics-board-a2","branch":"board-a2","threadId":"thread-a2","startedBy":"local"}}',
  '{}', 1, 'local', '2026-01-03 00:00:00+00', '2026-01-07 00:00:00+00', '2026-01-07 00:00:00+00'),
 ('74000000-0000-4000-8000-0000000000a3', 'local', 'e4400000-0000-4000-8000-000000000001', '73000000-0000-4000-8000-0000000000a3', 'oracle', '["doing"]',
  '[{"stage":"todo","enteredAt":"2026-01-06T00:00:00.000Z","exitedAt":"2026-01-10T00:00:00.000Z","exitedBy":"local"},{"stage":"doing","enteredAt":"2026-01-10T00:00:00.000Z","by":"local"}]',
  '{"planning":{"sessionId":"metrics-board-a3","branch":"board-a3","threadId":"thread-a3","startedBy":"local"}}',
  '{}', 1, 'local', '2026-01-06 00:00:00+00', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00'),
 ('74000000-0000-4000-8000-0000000000a4', 'local', 'e4400000-0000-4000-8000-000000000001', '73000000-0000-4000-8000-0000000000a4', 'oracle', '["todo"]',
  '[{"stage":"todo","enteredAt":"2026-01-12T00:00:00.000Z","by":"local"}]',
  '{"planning":{"sessionId":"metrics-board-a4","branch":"board-a4","threadId":"thread-a4","startedBy":"local"}}',
  '{}', 1, 'local', '2026-01-12 00:00:00+00', '2026-01-12 00:00:00+00', '2026-01-12 00:00:00+00'),
 ('74000000-0000-4000-8000-0000000000a5', 'local', 'e4400000-0000-4000-8000-000000000001', '73000000-0000-4000-8000-0000000000a5', 'oracle', '["done"]',
  '[{"stage":"todo","enteredAt":"2026-01-13T00:00:00.000Z","exitedAt":"2026-01-14T00:00:00.000Z","exitedBy":"local"},{"stage":"legacy","enteredAt":"2026-01-14T00:00:00.000Z","exitedAt":"2026-01-15T00:00:00.000Z","exitedBy":"local"},{"stage":"done","enteredAt":"2026-01-15T00:00:00.000Z","by":"local"}]',
  '{"planning":{"sessionId":"metrics-board-a5","branch":"board-a5","threadId":"thread-a5","startedBy":"local"}}',
  '{}', 1, 'local', '2026-01-13 00:00:00+00', '2026-01-15 00:00:00+00', '2026-01-15 00:00:00+00'),
 ('74000000-0000-4000-8000-0000000000a6', 'local', 'e4400000-0000-4000-8000-000000000001', '73000000-0000-4000-8000-0000000000a6', 'ghost', '["todo"]',
  '[{"stage":"todo","enteredAt":"2026-01-11T00:00:00.000Z","by":"local"}]',
  '{"planning":{"sessionId":"metrics-board-a6","branch":"board-a6","threadId":"thread-a6","startedBy":"local"}}',
  '{}', 1, 'local', '2026-01-11 00:00:00+00', '2026-01-11 00:00:00+00', '2026-01-11 00:00:00+00'),
 ('74000000-0000-4000-8000-0000000000a7', 'local', 'e4400000-0000-4000-8000-000000000001', '73000000-0000-4000-8000-0000000000a7', 'work', '["done"]',
  '[{"stage":"todo","enteredAt":"2026-01-02T00:00:00.000Z","exitedAt":"2026-01-08T00:00:00.000Z","exitedBy":"local"},{"stage":"done","enteredAt":"2026-01-08T00:00:00.000Z","by":"local"}]',
  '{"planning":{"sessionId":"metrics-board-a7","branch":"board-a7","threadId":"thread-a7","startedBy":"local"}}',
  '{}', 1, 'local', '2026-01-02 00:00:00+00', '2026-01-08 00:00:00+00', '2026-01-08 00:00:00+00'),
 ('74000000-0000-4000-8000-0000000000a8', 'local', 'e4400000-0000-4000-8000-000000000001', '73000000-0000-4000-8000-0000000000a8', 'oracle', '[]',
  '[{"stage":"todo","enteredAt":"2026-01-14T00:00:00.000Z","by":"local"}]',
  '{}', '{}', 1, 'local', '2026-01-14 00:00:00+00', '2026-01-14 00:00:00+00', '2026-01-14 00:00:00+00'),
 ('74000000-0000-4000-8000-0000000000a9', 'local', 'e4400000-0000-4000-8000-000000000001', '73000000-0000-4000-8000-0000000000a9', 'work', '[]', '[]',
  '{"planning":{"sessionId":"metrics-board-a9","branch":"board-a9","threadId":"thread-a9","startedBy":"local"}}',
  '{}', 1, 'local', '2024-06-15 00:00:00+00', '2024-06-15 00:00:00+00', '2024-06-15 00:00:00+00');
COMMIT;
