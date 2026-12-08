-- Disposable-lab fixtures for the body-addressed controller create guard (canReachResource).
-- Load only through the guarded lab runner, after the server has created its schema once.
-- Re-runnable: fixed ids are deleted and inserted again. All data is synthetic and non-production.
--
-- Project L (a6100000-...-000000000001) belongs to org local; project O belongs to other-org.
-- Session V is visible to the local viewer (org visibility); session P is private to other-user.

BEGIN;

DO $$
BEGIN
  IF current_database() <> 'scarlett_rust_parity' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
  IF to_regclass('factory_projects') IS NULL
     OR to_regclass('source_control_sessions') IS NULL
     OR to_regclass('factory_project_source_control_connections') IS NULL
     OR to_regclass('factory_project_repositories') IS NULL THEN
    RAISE EXCEPTION 'schema is missing; start the Scarlett server once before loading fixtures';
  END IF;
END $$;

DELETE FROM source_control_sessions WHERE id IN (
  '7e100000-0000-4000-8000-000000000001', '7e100000-0000-4000-8000-000000000002');
DELETE FROM factory_project_repositories WHERE id = 'e6100000-0000-4000-8000-000000000001';
DELETE FROM factory_project_source_control_connections WHERE id = 'd6100000-0000-4000-8000-000000000001';
DELETE FROM factory_projects WHERE id IN (
  'a6100000-0000-4000-8000-000000000001', 'a6100000-0000-4000-8000-000000000002');

INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES
  ('a6100000-0000-4000-8000-000000000001', 'local', 'local', 'Reach local project',
   '2026-04-01 08:00:00+00', '2026-04-01 08:00:00+00'),
  ('a6100000-0000-4000-8000-000000000002', 'other-org', 'other-user', 'Reach other-org project',
   '2026-04-01 08:00:00+00', '2026-04-01 08:00:00+00');

INSERT INTO factory_project_source_control_connections (
  id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at
) VALUES
  ('d6100000-0000-4000-8000-000000000001', 'a6100000-0000-4000-8000-000000000001', 'github',
   'b6100000-0000-4000-8000-000000000001', 'local', '2026-04-01 08:00:00+00');

INSERT INTO factory_project_repositories (
  id, connection_id, repository_id, branch, setup_command, teardown_command, position, in_environment,
  last_build_status, last_build_error, created_at, updated_at
) VALUES
  ('e6100000-0000-4000-8000-000000000001', 'd6100000-0000-4000-8000-000000000001',
   'c6100000-0000-4000-8000-000000000001', 'main', NULL, NULL, 1, true, 'configured', NULL,
   '2026-04-01 08:00:00+00', '2026-04-01 08:00:00+00');

INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('7e100000-0000-4000-8000-000000000001', 'reach-visible-session',
   'e6100000-0000-4000-8000-000000000001', 'a6100000-0000-4000-8000-000000000001', 'local', 'other-user',
   'user/reach-visible', 'main', 'Reach visible', 'org', '2026-04-01 08:00:00+00', '2026-04-01 08:00:00+00'),
  ('7e100000-0000-4000-8000-000000000002', 'reach-private-session',
   'e6100000-0000-4000-8000-000000000001', 'a6100000-0000-4000-8000-000000000001', 'local', 'other-user',
   'user/reach-private', 'main', 'Reach private', 'private', '2026-04-01 08:00:00+00', '2026-04-01 08:00:00+00');

COMMIT;
