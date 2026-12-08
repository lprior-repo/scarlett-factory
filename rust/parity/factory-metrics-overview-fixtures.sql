-- Only for the isolated, vendor-initialized Scarlett replay database.
-- One factory run created before every window under test. Node's daysCovered starts at the
-- earlier of the window start and the board's first factory run, so this row makes each window
-- start its own UTC day. It has no stage history, so it adds no completions or lead-time samples.
BEGIN;
DELETE FROM factory_board_items WHERE id = '72000000-0000-4000-8000-0000000000e1';
DELETE FROM factory_work_items WHERE id = '71000000-0000-4000-8000-0000000000e1';
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, description, created_at, updated_at)
VALUES ('71000000-0000-4000-8000-0000000000e1', 'local', 'a1000000-0000-4000-8000-000000000001',
   'Pre-window factory run', '', '2024-06-15 00:00:00+00', '2024-06-15 00:00:00+00');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
  sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
VALUES ('72000000-0000-4000-8000-0000000000e1', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-0000000000e1', 'work', '[]', '[]',
   '{"planning":{"sessionId":"metrics-early","branch":"early","threadId":"thread-early","startedBy":"local"}}',
   '{}', 1, 'local', '2024-06-15 00:00:00+00', '2024-06-15 00:00:00+00', '2024-06-15 00:00:00+00');
COMMIT;
