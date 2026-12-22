DELETE FROM work_items WHERE factory_project_id = '$PROJECT';
DELETE FROM factory_board_items WHERE factory_project_id = '$PROJECT';
DELETE FROM factory_board_versions WHERE factory_project_id = '$PROJECT';
INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES ('$PROJECT', 'local', 'local', 'legacy list cache fixture', 'org',
        '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;
INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES (
  '$CARD', 'local', '$PROJECT', 'work', NULL, NULL, NULL, 'Legacy list cache card', NULL,
  '["planning"]', '[]', '{}', '{}', NULL, 1, 'local', '2026-01-12T00:00:00Z', '2026-01-12T00:00:00Z'
);
