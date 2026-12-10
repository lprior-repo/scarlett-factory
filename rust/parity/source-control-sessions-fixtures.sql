-- Sessions for repository e1000000-0000-4000-8000-000000000001, covering the visibility and owner
-- branches of the native list route. Reloaded by replay-factory-source-control.sh after the storage fixture.
-- The original lists rows with no orderBy (Postgres heap order), so the table is truncated to keep
-- heap order equal to insertion order, which is also created_at order here.
TRUNCATE source_control_sessions;
INSERT INTO source_control_sessions (
    id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch,
    title, visibility, origin_session_id, origin_thread_id, origin_muted_at, sandbox_id, sandbox_workdir,
    materialized_at, first_message_at, first_meaningful_exec_at, created_at, updated_at
) VALUES
 ('51000000-0000-4000-8000-000000000001', 'sess-org', 'e1000000-0000-4000-8000-000000000001',
  'a1000000-0000-4000-8000-000000000001', 'local', 'local', 'feature/org', 'main', 'Org session', 'org',
  NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
 ('51000000-0000-4000-8000-000000000002', 'sess-other-private', 'e1000000-0000-4000-8000-000000000001',
  'a1000000-0000-4000-8000-000000000001', 'local', 'someone-else', 'feature/hidden', 'main', 'Hidden', 'private',
  NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z'),
 ('51000000-0000-4000-8000-000000000003', 'sess-own-private', 'e1000000-0000-4000-8000-000000000001',
  'a1000000-0000-4000-8000-000000000001', 'local', 'local', 'feature/own', 'main', 'Own private', 'private',
  'origin-1', 'thread-1', '2026-01-04T00:00:00Z', 'sandbox-1', '/workspace', '2026-01-03T00:00:00Z',
  '2026-01-03T00:00:01Z', '2026-01-03T00:00:02Z', '2026-01-03T00:00:00Z', '2026-01-03T00:00:03Z'),
 ('51000000-0000-4000-8000-000000000004', 'sess-factory-owned', 'e1000000-0000-4000-8000-000000000001',
  'a1000000-0000-4000-8000-000000000001', 'local', 'factory-project:a1000000-0000-4000-8000-000000000001',
  'feature/factory', 'main', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
  '2026-01-05T00:00:00Z', '2026-01-05T00:00:00Z');
