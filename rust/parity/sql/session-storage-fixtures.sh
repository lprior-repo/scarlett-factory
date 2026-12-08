# Verbatim SQL from session-storage-fixtures.sql. Usage: . sql/session-storage-fixtures.sh; session_storage_fixtures_sql | psql ...
session_storage_fixtures_sql() {
  sed "s|\${SCARLETT_PARITY_DB:-scarlett_rust_parity}|${SCARLETT_PARITY_DB:-scarlett_rust_parity}|g" <<'SQL'
-- Disposable-lab fixtures for the native GET .../threads/:threadId/messages guard and paging cases.
-- Load after transcript-fixtures.sql and project-storage-fixtures.sql, through the guarded lab
-- runner only. Re-runnable: fixed ids are deleted and inserted again.
-- Reuses project-storage rows: repository links e1000000-...-000000000001 (GitHub connection d1,
-- project a1000000-...-000000000001) and e1000000-...-000000000005 (GitLab connection d3).

BEGIN;

DO $$
BEGIN
  IF current_database() <> '${SCARLETT_PARITY_DB:-scarlett_rust_parity}' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
  IF to_regclass('source_control_sessions') IS NULL
     OR to_regclass('mastra_threads') IS NULL
     OR to_regclass('mastra_messages') IS NULL
     OR to_regclass('factory_project_repositories') IS NULL
     OR NOT EXISTS (SELECT 1 FROM factory_project_repositories WHERE id = 'e1000000-0000-4000-8000-000000000001')
     OR NOT EXISTS (SELECT 1 FROM factory_project_repositories WHERE id = 'e1000000-0000-4000-8000-000000000005') THEN
    RAISE EXCEPTION 'load transcript-fixtures.sql and project-storage-fixtures.sql before session-storage-fixtures.sql';
  END IF;
END $$;

-- Remove only this fixture's rows, children first.
DELETE FROM mastra_messages WHERE thread_id IN (
  'scarlett-session-linked-owner', 'scarlett-session-github-private-peer',
  'scarlett-session-gitlab-other-org', 'scarlett-session-local-project',
  'scarlett-session-foreign-project', 'scarlett-session-resource-filter',
  'scarlett-session-timestamp', 'scarlett-session-key-order',
  'scarlett-session-wrong-thread', 'scarlett-session-foreign-thread');
DELETE FROM mastra_threads WHERE id IN (
  'scarlett-session-linked-owner', 'scarlett-session-github-private-peer',
  'scarlett-session-gitlab-other-org', 'scarlett-session-local-project',
  'scarlett-session-foreign-project', 'scarlett-session-resource-filter',
  'scarlett-session-timestamp', 'scarlett-session-key-order',
  'scarlett-session-wrong-thread', 'scarlett-session-foreign-thread');
DELETE FROM source_control_sessions WHERE session_id IN (
  'scarlett-session-linked-owner', 'scarlett-session-github-private-peer',
  'scarlett-session-gitlab-other-org', 'scarlett-session-local-project',
  'scarlett-session-foreign-project', 'scarlett-session-resource-filter',
  'scarlett-session-timestamp', 'scarlett-session-key-order',
  'scarlett-session-wrong-thread');

-- Threads. A session's thread shares its id, and its resourceId is the session's resource.
-- wrong-thread: the session's own thread is readable, the requested one is not on its resource.
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('scarlett-session-linked-owner', 'local', 'Linked owner', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-session-github-private-peer', 'peer-user', 'GitHub private peer', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-session-gitlab-other-org', 'local', 'GitLab other org', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-session-local-project', 'a1000000-0000-4000-8000-000000000001', 'Local project resource', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-session-foreign-project', 'a1000000-0000-4000-8000-000000000007', 'Foreign project resource', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-session-resource-filter', 'local', 'Resource filter', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-session-timestamp', 'local', 'Timestamp columns', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-session-key-order', 'local', 'Stored key order', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-session-wrong-thread', 'local', 'Wrong thread resource', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-session-foreign-thread', 'peer-user', 'Requested thread on another resource', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00');

-- Sessions. Each (repository, user, branch) and (project, user, branch) is distinct.
-- project_repository_id is the text form of factory_project_repositories.id.
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  -- Owner on a GitHub link, org-visible: allowed.
  ('76000000-0000-4000-8000-000000000001', 'scarlett-session-linked-owner',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/linked-owner', 'main', 'Linked owner', 'org', '2026-02-01 00:00:00', '2026-02-01 00:00:00'),
  -- Another user's private session on a GitHub link: 404 Session not found.
  ('76000000-0000-4000-8000-000000000002', 'scarlett-session-github-private-peer',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'peer-user',
   'parity/github-private', 'main', 'GitHub private peer', 'private', '2026-02-01 00:00:00', '2026-02-01 00:00:00'),
  -- Session in other-org on a local GitLab link: 404 Session not found.
  ('76000000-0000-4000-8000-000000000003', 'scarlett-session-gitlab-other-org',
   'e1000000-0000-4000-8000-000000000005', 'a1000000-0000-4000-8000-000000000001', 'other-org', 'local',
   'parity/gitlab-other-org', 'develop', 'GitLab other org', 'org', '2026-02-01 00:00:00', '2026-02-01 00:00:00'),
  -- Org-visible session whose resource is a local Factory project: allowed.
  ('76000000-0000-4000-8000-000000000004', 'scarlett-session-local-project',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'peer-user',
   'parity/local-project', 'main', 'Local project resource', 'org', '2026-02-01 00:00:00', '2026-02-01 00:00:00'),
  -- Org-visible session whose resource is an other-org Factory project: 404 Session not found.
  ('76000000-0000-4000-8000-000000000005', 'scarlett-session-foreign-project',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'peer-user',
   'parity/foreign-project', 'main', 'Foreign project resource', 'org', '2026-02-01 00:00:00', '2026-02-01 00:00:00'),
  -- Owner's session with a foreign-resource row on its thread.
  ('76000000-0000-4000-8000-000000000006', 'scarlett-session-resource-filter',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/resource-filter', 'main', 'Resource filter', 'org', '2026-02-01 00:00:00', '2026-02-01 00:00:00'),
  -- Owner's session for timestamp column ordering.
  ('76000000-0000-4000-8000-000000000007', 'scarlett-session-timestamp',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/timestamp', 'main', 'Timestamp columns', 'org', '2026-02-01 00:00:00', '2026-02-01 00:00:00'),
  -- Owner's session for stored content key order.
  ('76000000-0000-4000-8000-000000000008', 'scarlett-session-key-order',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/key-order', 'main', 'Stored key order', 'org', '2026-02-01 00:00:00', '2026-02-01 00:00:00'),
  -- Owner's session whose requested thread is on another resource (delegated).
  ('76000000-0000-4000-8000-000000000009', 'scarlett-session-wrong-thread',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/wrong-thread', 'main', 'Wrong thread resource', 'org', '2026-02-01 00:00:00', '2026-02-01 00:00:00');

-- Messages. Each row sets both timestamp columns; the Z column is what the page reads.
-- Content is the stored v2 text shape unless noted.
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  -- linked-owner: two messages on the owner's resource.
  ('scarlett-session-msg-owner-1', 'scarlett-session-linked-owner',
   '{"format":2,"parts":[{"type":"text","text":"Owner message one"}]}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'local'),
  ('scarlett-session-msg-owner-2', 'scarlett-session-linked-owner',
   '{"format":2,"parts":[{"type":"text","text":"Owner message two"}]}', 'assistant', 'text',
   '2026-02-01 00:00:02+00', '2026-02-01 00:00:02+00', 'local'),
  -- github-private-peer: readable thread, denied by session visibility.
  ('scarlett-session-msg-peer-1', 'scarlett-session-github-private-peer',
   '{"format":2,"parts":[{"type":"text","text":"Private peer message"}]}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'peer-user'),
  -- gitlab-other-org: readable thread, denied by org.
  ('scarlett-session-msg-other-org-1', 'scarlett-session-gitlab-other-org',
   '{"format":2,"parts":[{"type":"text","text":"Other org message"}]}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'local'),
  -- local-project: messages on the project resource.
  ('scarlett-session-msg-project-1', 'scarlett-session-local-project',
   '{"format":2,"parts":[{"type":"text","text":"Project resource message"}]}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'a1000000-0000-4000-8000-000000000001'),
  -- foreign-project: readable message, denied by project org.
  ('scarlett-session-msg-foreign-1', 'scarlett-session-foreign-project',
   '{"format":2,"parts":[{"type":"text","text":"Foreign project message"}]}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'a1000000-0000-4000-8000-000000000007'),
  -- resource-filter: three owner rows and one foreign-resource row on the same thread.
  ('scarlett-session-msg-filter-1', 'scarlett-session-resource-filter',
   '{"format":2,"parts":[{"type":"text","text":"Filter one"}]}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'local'),
  ('scarlett-session-msg-filter-2', 'scarlett-session-resource-filter',
   '{"format":2,"parts":[{"type":"text","text":"Filter foreign"}]}', 'assistant', 'text',
   '2026-02-01 00:00:02+00', '2026-02-01 00:00:02+00', 'peer-user'),
  ('scarlett-session-msg-filter-3', 'scarlett-session-resource-filter',
   '{"format":2,"parts":[{"type":"text","text":"Filter two"}]}', 'assistant', 'text',
   '2026-02-01 00:00:03+00', '2026-02-01 00:00:03+00', 'local'),
  ('scarlett-session-msg-filter-4', 'scarlett-session-resource-filter',
   '{"format":2,"parts":[{"type":"text","text":"Filter three"}]}', 'user', 'text',
   '2026-02-01 00:00:04+00', '2026-02-01 00:00:04+00', 'local'),
  -- timestamp: x has createdAt later than y, but createdAtZ earlier than y. Opposite columns.
  ('scarlett-session-msg-ts-x', 'scarlett-session-timestamp',
   '{"format":2,"parts":[{"type":"text","text":"Timestamp x"}]}', 'user', 'text',
   '2026-02-01 00:00:02+00', '2026-02-01 00:00:01+00', 'local'),
  ('scarlett-session-msg-ts-y', 'scarlett-session-timestamp',
   '{"format":2,"parts":[{"type":"text","text":"Timestamp y"}]}', 'assistant', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:02+00', 'local'),
  -- key-order: stored content with parts before format and text before type.
  ('scarlett-session-msg-order-1', 'scarlett-session-key-order',
   '{"parts":[{"text":"Key order fixture","type":"text"}],"format":2}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'local'),
  -- wrong-thread: the session's own thread is readable.
  ('scarlett-session-msg-wrong-own-1', 'scarlett-session-wrong-thread',
   '{"format":2,"parts":[{"type":"text","text":"Own thread message"}]}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'local'),
  -- wrong-thread: requested thread whose resource is peer-user, not the session's resource.
  ('scarlett-session-msg-wrong-foreign-1', 'scarlett-session-foreign-thread',
   '{"format":2,"parts":[{"type":"text","text":"Foreign thread message"}]}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'peer-user');

COMMIT;
SQL
}
