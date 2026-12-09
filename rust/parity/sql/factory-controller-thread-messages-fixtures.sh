# Verbatim SQL for the native GET .../threads/:threadId/messages capture cases. Usage:
# . sql/factory-controller-thread-messages-fixtures.sh; factory_controller_thread_messages_fixtures_sql | psql ...
# Load after transcript-fixtures.sql and project-storage-fixtures.sql, through the guarded lab runner.
# Re-runnable: fixed ids are deleted and inserted again.
factory_controller_thread_messages_fixtures_sql() {
  cat <<'SQL'
-- Disposable-lab fixtures for orderBy direction, legacy limit, system drop, and type modeling.
BEGIN;

DO $$
BEGIN
  IF current_database() <> 'scarlett_rust_parity' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
  IF to_regclass('mastra_threads') IS NULL
     OR to_regclass('mastra_messages') IS NULL THEN
    RAISE EXCEPTION 'load transcript-fixtures.sql before factory-controller-thread-messages-fixtures.sql';
  END IF;
END $$;

-- Remove only this fixture's rows, children first.
DELETE FROM mastra_messages WHERE thread_id IN ('scarlett-tm-thread', 'scarlett-tm-wrong-thread', 'scarlett-tm-empty');
DELETE FROM mastra_threads WHERE id IN ('scarlett-tm-thread', 'scarlett-tm-wrong-thread', 'scarlett-tm-empty');
DELETE FROM source_control_sessions WHERE session_id IN ('scarlett-tm-thread', 'scarlett-tm-wrong-thread');

-- Threads. scarlett-tm-thread is the owner's readable thread; scarlett-tm-wrong-thread is on a peer resource.
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('scarlett-tm-thread', 'local', 'Messages order fixture', '{}', '2026-03-01 00:00:00+00', '2026-03-01 00:00:00+00'),
  ('scarlett-tm-wrong-thread', 'peer-user', 'Messages wrong thread', '{}', '2026-03-01 00:00:00+00', '2026-03-01 00:00:00+00'),
  ('scarlett-tm-empty', 'local', 'Messages empty thread', '{}', '2026-03-01 00:00:00+00', '2026-03-01 00:00:00+00');

-- Sessions. Owner's sessions so the guard passes for the native path.
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('77000000-0000-4000-8000-000000000001', 'scarlett-tm-thread',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/messages-thread', 'main', 'Messages order fixture', 'org', '2026-03-01 00:00:00', '2026-03-01 00:00:00'),
  ('77000000-0000-4000-8000-000000000002', 'scarlett-tm-wrong-thread',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/messages-wrong-thread', 'main', 'Messages wrong thread', 'org', '2026-03-01 00:00:00', '2026-03-01 00:00:00');

-- Messages. Five rows with distinct createdAtZ so ASC/DESC order is observable; one system row
-- (dropped by the native role allowlist) and varied types for the type modeling case.
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  ('tm-msg-1', 'scarlett-tm-thread',
   '{"format":2,"parts":[{"type":"text","text":"Order message one"}]}', 'user', 'text',
   '2026-03-01 00:00:01+00', '2026-03-01 00:00:01+00', 'local'),
  ('tm-msg-2', 'scarlett-tm-thread',
   '{"format":2,"parts":[{"type":"text","text":"Order message two"}]}', 'assistant', 'text',
   '2026-03-01 00:00:02+00', '2026-03-01 00:00:02+00', 'local'),
  ('tm-msg-3', 'scarlett-tm-thread',
   '{"format":2,"parts":[{"type":"text","text":"Order system message"}]}', 'system', 'text',
   '2026-03-01 00:00:03+00', '2026-03-01 00:00:03+00', 'local'),
  ('tm-msg-4', 'scarlett-tm-thread',
   '{"format":2,"parts":[{"type":"text","text":"Order message four"}]}', 'user', 'data-tool-result',
   '2026-03-01 00:00:04+00', '2026-03-01 00:00:04+00', 'local'),
  ('tm-msg-5', 'scarlett-tm-thread',
   '{"format":2,"parts":[{"type":"text","text":"Order message five"}]}', 'assistant', 'reasoning',
   '2026-03-01 00:00:05+00', '2026-03-01 00:00:05+00', 'local'),
  -- scarlett-tm-wrong-thread: a single row on the peer resource for the thread resource-mismatch case.
  ('tm-wrong-msg-1', 'scarlett-tm-wrong-thread',
   '{"format":2,"parts":[{"type":"text","text":"Wrong thread message"}]}', 'user', 'text',
   '2026-03-01 00:00:01+00', '2026-03-01 00:00:01+00', 'peer-user');

COMMIT;
SQL
}
