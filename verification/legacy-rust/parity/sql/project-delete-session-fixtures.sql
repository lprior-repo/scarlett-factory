BEGIN;

-- Local session on the linked repository, referenced by a board item and a session-link row.
-- A foreign-org session on the same repository is removed by connection cleanup without retirement.
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch,
  title, visibility, sandbox_id, created_at, updated_at
) VALUES
  ('f5000000-0000-4000-8000-0000000000d2', 'fixture-delete-session-local', 'e1000000-0000-4000-8000-0000000000d2',
   'a1000000-0000-4000-8000-0000000000d2', 'local', 'local', 'feature/delete', 'main',
   'Delete local session', 'private', NULL, '2026-01-03T10:00:02Z', '2026-01-03T10:00:02Z'),
  ('f5000000-0000-4000-8000-0000000000d3', 'fixture-delete-session-foreign', 'e1000000-0000-4000-8000-0000000000d2',
   'a1000000-0000-4000-8000-0000000000d2', 'other-org', 'other-user', 'feature/foreign', 'main',
   'Delete foreign session', 'private', NULL, '2026-01-03T10:00:03Z', '2026-01-03T10:00:03Z');

INSERT INTO source_control_session_repositories (
  id, session_id, project_repository_id, branch, change_request_id, change_request_url,
  pushed_at, created_at, updated_at
) VALUES
  ('f7000000-0000-4000-8000-0000000000d2', 'fixture-delete-session-local', 'e1000000-0000-4000-8000-0000000000d2',
   'feature/delete', NULL, NULL, '2026-01-03T10:00:02Z', '2026-01-03T10:00:02Z', '2026-01-03T10:00:02Z'),
  ('f7000000-0000-4000-8000-0000000000d3', 'fixture-delete-session-foreign', 'e1000000-0000-4000-8000-0000000000d2',
   'feature/foreign', NULL, NULL, '2026-01-03T10:00:03Z', '2026-01-03T10:00:03Z', '2026-01-03T10:00:03Z');

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES
  ('f8000000-0000-4000-8000-0000000000d2', 'local', 'a1000000-0000-4000-8000-0000000000d2', 'Delete fixture local', '2026-01-03T10:00:04Z', '2026-01-03T10:00:04Z'),
  ('f8000000-0000-4000-8000-0000000000d3', 'other-org', 'a1000000-0000-4000-8000-0000000000d3', 'Delete fixture foreign', '2026-01-03T10:00:04Z', '2026-01-03T10:00:04Z');
INSERT INTO factory_board_items (
  id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions,
  created_by, created_at, updated_at
) VALUES
  ('f6000000-0000-4000-8000-0000000000d2', 'local', 'a1000000-0000-4000-8000-0000000000d2',
   'f8000000-0000-4000-8000-0000000000d2', NULL, '["open"]', '[]',
   '{"local":{"sessionId":"fixture-delete-session-local"},"kept":{"sessionId":"fixture-delete-session-kept"}}',
   'local', '2026-01-03T10:00:04Z', '2026-01-03T10:00:04Z'),
  ('f6000000-0000-4000-8000-0000000000d3', 'other-org', 'a1000000-0000-4000-8000-0000000000d3',
   'f8000000-0000-4000-8000-0000000000d3', NULL, '["open"]', '[]',
   '{"foreign":{"sessionId":"fixture-delete-session-foreign"}}',
   'other-user', '2026-01-03T10:00:04Z', '2026-01-03T10:00:04Z');

COMMIT;
