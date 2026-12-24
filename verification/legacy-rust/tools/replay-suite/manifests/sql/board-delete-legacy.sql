DELETE FROM work_items WHERE id = '$CARD';
DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id = '$PROJECT' AND board_key = '$BOARD';
DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = '$PROJECT' AND board_key = '$BOARD';

INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES (
  '$CARD', 'local', '$PROJECT', '$BOARD', NULL, NULL, NULL, 'Legacy occupied card', NULL,
  '["open"]', '[]', '{}', '{}', NULL, 1, 'local', '2026-01-15T00:00:00Z', '2026-01-15T00:00:00Z'
);
