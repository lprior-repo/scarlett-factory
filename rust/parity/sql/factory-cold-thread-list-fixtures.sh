# Verbatim SQL from factory-cold-thread-list-fixtures.sql. Usage: . sql/factory-cold-thread-list-fixtures.sh; factory_cold_thread_list_fixtures_sql | psql ...
factory_cold_thread_list_fixtures_sql() {
  cat <<'SQL'
-- Populated cold GET /api/agent-controller/code/sessions/:sessionId/threads fixtures.
-- Load after transcript-fixtures.sql and project-storage-fixtures.sql, through the guarded lab runner only.
-- Re-runnable: fixed ids are deleted and inserted again.
-- Reuses project-storage rows: project a1000000-...-000000000001 (org local) and a1000000-...-000000000007 (org other-org),
-- repository link e1000000-...-000000000001 (GitHub connection d1000000-...-000000000001).

BEGIN;

DO $$
BEGIN
  IF current_database() <> 'scarlett_rust_parity' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
  IF to_regclass('source_control_sessions') IS NULL
     OR to_regclass('mastra_threads') IS NULL
     OR to_regclass('factory_projects') IS NULL
     OR NOT EXISTS (SELECT 1 FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000001')
     OR NOT EXISTS (SELECT 1 FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000007')
     OR NOT EXISTS (SELECT 1 FROM factory_project_repositories WHERE id = 'e1000000-0000-4000-8000-000000000001') THEN
    RAISE EXCEPTION 'load transcript-fixtures.sql and project-storage-fixtures.sql before factory-cold-thread-list-fixtures.sql';
  END IF;
END $$;

DELETE FROM mastra_messages WHERE thread_id LIKE 'ct-%';
DELETE FROM mastra_threads WHERE id LIKE 'ct-%';
DELETE FROM source_control_sessions WHERE session_id LIKE 'ct-%';

-- Threads on the reachable project resource. updatedAt desc is the listing order; ct-tie-a and ct-tie-b share a time.
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ") VALUES
  ('ct-t-03', 'a1000000-0000-4000-8000-000000000001', 'Third', '{"projectPath":"/a","kind":"planning"}', '2026-03-01 00:00:03+00', '2026-03-01 00:00:13+00', '2026-03-01 00:00:03+00', '2026-03-01 00:00:13+00'),
  ('ct-t-02', 'a1000000-0000-4000-8000-000000000001', 'Second', '{"currentModelId":"openai/gpt-x","ownerId":"local","thinkingLevel":"high","modeModelId_build":"openai/gpt-y","projectPath":"/b","rank":7,"forkedSubagent":false}', '2026-03-01 00:00:02+00', '2026-03-01 00:00:12+00', '2026-03-01 00:00:02+00', '2026-03-01 00:00:12+00'),
  ('ct-t-01', 'a1000000-0000-4000-8000-000000000001', 'First', '{"projectPath":"/a"}', '2026-03-01 00:00:01+00', '2026-03-01 00:00:11+00', '2026-03-01 00:00:01+00', '2026-03-01 00:00:11+00'),
  ('ct-tie-a', 'a1000000-0000-4000-8000-000000000001', 'Tie A', '{"projectPath":"/a"}', '2026-03-01 00:00:00+00', '2026-03-02 00:00:00+00', '2026-03-01 00:00:00+00', '2026-03-02 00:00:00+00'),
  ('ct-tie-b', 'a1000000-0000-4000-8000-000000000001', 'Tie B', '{}', '2026-03-01 00:00:00+00', '2026-03-02 00:00:00+00', '2026-03-01 00:00:00+00', '2026-03-02 00:00:00+00'),
  ('ct-forked', 'a1000000-0000-4000-8000-000000000001', 'Forked subagent', '{"forkedSubagent":true,"projectPath":"/a"}', '2026-03-01 00:00:00+00', '2026-03-03 00:00:00+00', '2026-03-01 00:00:00+00', '2026-03-03 00:00:00+00'),
  ('ct-owner', 'a1000000-0000-4000-8000-000000000001', 'Owner session thread', '{"projectPath":"/a"}', '2026-03-01 00:00:04+00', '2026-03-01 00:00:14+00', '2026-03-01 00:00:04+00', '2026-03-01 00:00:14+00'),
  ('ct-untitled', 'a1000000-0000-4000-8000-000000000001', '', '{"projectPath":"/a"}', '2026-03-01 00:00:05+00', '2026-03-01 00:00:15+00', '2026-03-01 00:00:05+00', '2026-03-01 00:00:15+00');

-- Sixty threads newer than every match but outside the /a tag filter, so a limited filtered listing has to page past them.
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
SELECT 'ct-crowd-' || lpad(n::text, 2, '0'), 'a1000000-0000-4000-8000-000000000001', 'Crowd ' || n,
       '{"projectPath":"/other"}'::jsonb,
       '2026-03-04 00:00:00+00'::timestamptz, '2026-03-04 00:00:00+00'::timestamptz + make_interval(secs => n),
       '2026-03-04 00:00:00+00'::timestamptz, '2026-03-04 00:00:00+00'::timestamptz + make_interval(secs => n)
FROM generate_series(1, 60) AS n;

-- The fallback thread: a session id with no session row, resolved through the thread that shares its id.
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ") VALUES
  ('ct-fallback', 'a1000000-0000-4000-8000-000000000001', 'Fallback session thread', '{"projectPath":"/a"}', '2026-03-01 00:00:06+00', '2026-03-01 00:00:16+00', '2026-03-01 00:00:06+00', '2026-03-01 00:00:16+00');

-- Threads on resources the viewer must not reach through these session ids.
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ") VALUES
  ('ct-other-org', 'a1000000-0000-4000-8000-000000000007', 'Other org thread', '{"projectPath":"/a"}', '2026-03-01 00:00:07+00', '2026-03-01 00:00:17+00', '2026-03-01 00:00:07+00', '2026-03-01 00:00:17+00'),
  ('ct-peer-only', 'peer-user', 'Peer resource thread', '{"projectPath":"/a"}', '2026-03-01 00:00:08+00', '2026-03-01 00:00:18+00', '2026-03-01 00:00:08+00', '2026-03-01 00:00:18+00'),
  ('ct-orphan', 'peer-user', 'Orphan fallback thread', '{}', '2026-03-01 00:00:09+00', '2026-03-01 00:00:19+00', '2026-03-01 00:00:09+00', '2026-03-01 00:00:19+00');

-- Session rows. A session's thread shares its id; its resourceId is the session's resource.
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76000000-0000-4000-8000-000000000011', 'ct-owner',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/ct-owner', 'main', 'Owner', 'org', '2026-03-01 00:00:00', '2026-03-01 00:00:00'),
  ('76000000-0000-4000-8000-000000000012', 'ct-peer-visible',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'peer-user',
   'parity/ct-peer-visible', 'main', 'Peer visible', 'org', '2026-03-01 00:00:00', '2026-03-01 00:00:00'),
  ('76000000-0000-4000-8000-000000000013', 'ct-private-peer',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'peer-user',
   'parity/ct-private-peer', 'main', 'Private peer', 'private', '2026-03-01 00:00:00', '2026-03-01 00:00:00'),
  ('76000000-0000-4000-8000-000000000014', 'ct-other-org',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'other-org', 'local',
   'parity/ct-other-org', 'main', 'Other org', 'org', '2026-03-01 00:00:00', '2026-03-01 00:00:00'),
  ('76000000-0000-4000-8000-000000000015', 'ct-foreign-resource',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/ct-foreign-resource', 'main', 'Foreign resource', 'org', '2026-03-01 00:00:00', '2026-03-01 00:00:00'),
  ('76000000-0000-4000-8000-000000000016', 'ct-peer-resource',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/ct-peer-resource', 'main', 'Peer resource', 'org', '2026-03-01 00:00:00', '2026-03-01 00:00:00');

COMMIT;
SQL
}
