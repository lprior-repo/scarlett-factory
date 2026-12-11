-- Synthetic visibility thread-move fixtures; load after session-title and session-mutation fixtures.
-- The guarded replay is the only intended caller. Fixed rows are safely replaceable.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DO $$
BEGIN
  IF current_database() <> 'scarlett_rust_parity'
     OR to_regclass('source_control_sessions') IS NULL
     OR to_regclass('mastra_threads') IS NULL
     OR NOT EXISTS (SELECT 1 FROM factory_project_repositories WHERE id = 'e1000000-0000-4000-8000-000000000014') THEN
    RAISE EXCEPTION 'load the disposable project-storage and session-row fixtures first';
  END IF;
END $$;

DELETE FROM mastra_messages WHERE thread_id LIKE 'parity-move-%';
DELETE FROM mastra_threads WHERE id LIKE 'parity-move-%';
DELETE FROM source_control_sessions WHERE session_id IN ('parity-move-main', 'parity-move-org');

INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76500000-0000-4000-8000-000000000031','parity-move-main','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/move-main','main','Move fixture org','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000032','parity-move-org','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/move-org','main','Move fixture private','private','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');

UPDATE source_control_sessions SET resources_migrated_at=created_at, visibility_checked_at=created_at
WHERE session_id IN ('parity-move-main', 'parity-move-org');

-- Org -> private: own and stamped threads on the project move to the owner; the peer-owned stamp
-- and the unstamped project thread stay put.
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('parity-move-main','a1000000-0000-4000-8000-000000000012','Own project thread','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:01Z'),
  ('parity-move-main-stamp','a1000000-0000-4000-8000-000000000012','Stamped project thread','{"factorySessionId":"parity-move-main","keep":"stamp-metadata"}','2026-01-01T00:00:00Z','2026-01-01T00:00:02Z'),
  ('parity-move-main-peer','peer-user','Stamped peer decoy','{"factorySessionId":"parity-move-main"}','2026-01-01T00:00:00Z','2026-01-01T00:00:03Z'),
  ('parity-move-main-unstamped','a1000000-0000-4000-8000-000000000012','Unstamped decoy','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:04Z'),
  -- Private -> org: own and stamped threads on the owner move to the project.
  ('parity-move-org','local','Own owner thread','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:05Z'),
  ('parity-move-org-stamp','local','Stamped owner thread','{"factorySessionId":"parity-move-org"}','2026-01-01T00:00:00Z','2026-01-01T00:00:06Z'),
  ('parity-move-org-peer','peer-user','Stamped peer decoy','{"factorySessionId":"parity-move-org"}','2026-01-01T00:00:00Z','2026-01-01T00:00:07Z'),
  ('parity-move-org-unstamped','local','Unstamped decoy','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:08Z');

INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "resourceId") VALUES
  ('parity-move-message-main','parity-move-main','{"format":2,"parts":[]}','user','v2','2026-01-01T00:00:00Z','a1000000-0000-4000-8000-000000000012'),
  ('parity-move-message-main-stamp','parity-move-main-stamp','{"format":2,"parts":[]}','user','v2','2026-01-01T00:00:00Z','a1000000-0000-4000-8000-000000000012'),
  ('parity-move-message-org','parity-move-org','{"format":2,"parts":[]}','user','v2','2026-01-01T00:00:00Z','local'),
  ('parity-move-message-org-stamp','parity-move-org-stamp','{"format":2,"parts":[]}','user','v2','2026-01-01T00:00:00Z','local');

UPDATE mastra_threads
SET "createdAtZ" = "createdAt" AT TIME ZONE 'UTC', "updatedAtZ" = "updatedAt" AT TIME ZONE 'UTC'
WHERE id LIKE 'parity-move-%';

COMMIT;
