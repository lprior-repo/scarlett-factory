# Verbatim SQL from sandbox-env-read-fixtures.sql. Usage: . sql/sandbox-env-read-fixtures.sh; sandbox_env_read_fixtures_sql | psql ...
sandbox_env_read_fixtures_sql() {
  cat <<'SQL'
-- Disposable-lab fixtures for GET /web/factory/projects/:id/sandbox-envs.
-- Run only in the disposable PostgreSQL lab. Requires project-storage-fixtures.sql to be loaded
-- first (it creates projects a1000000-...-001 through -007) and the server to have started once
-- so factory_sandbox_envs exists. Re-runnable: fixed ids are deleted and inserted again.
-- Values are synthetic legacy strings. The original boot encrypts them; GET never reads them.

BEGIN;

DO $$
BEGIN
  IF to_regclass('factory_projects') IS NULL
     OR to_regclass('factory_sandbox_envs') IS NULL THEN
    RAISE EXCEPTION 'load project-storage-fixtures.sql and start the server once before loading fixtures';
  END IF;
END $$;

DELETE FROM factory_sandbox_envs WHERE id IN (
  '76000000-0000-4000-8000-000000000001', '76000000-0000-4000-8000-000000000002',
  '76000000-0000-4000-8000-000000000003', '76000000-0000-4000-8000-000000000004',
  '76000000-0000-4000-8000-000000000005', '76000000-0000-4000-8000-000000000006');

INSERT INTO factory_sandbox_envs (
  id, org_id, project_id, name, value, applies_to, created_by, updated_by, created_at, updated_at
) VALUES
  -- Populated: local organization, project 001, names inserted out of order.
  ('76000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
   'ZETA_FLAG', 'parity-opaque-fixture', 'runtime', 'fixture-user', 'fixture-user',
   '2026-01-01T00:00:03.000Z', '2026-01-01T00:00:03.000Z'),
  ('76000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
   'API_BASE', 'parity-opaque-fixture', 'both', 'fixture-user', 'fixture-admin',
   '2026-01-01T00:00:01.250Z', '2026-01-01T00:00:04.500Z'),
  ('76000000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000001',
   'LOG_LEVEL', 'parity-opaque-fixture', 'build', 'fixture-user', 'fixture-user',
   '2026-01-01T00:00:02.000Z', '2026-01-01T00:00:02.000Z'),
  -- Same project name in another organization: must never appear for local.
  ('76000000-0000-4000-8000-000000000004', 'other-org', 'a1000000-0000-4000-8000-000000000001',
   'OTHER_ORG_ONLY', 'parity-opaque-fixture', 'runtime', 'fixture-other', 'fixture-other',
   '2026-01-01T00:00:05.000Z', '2026-01-01T00:00:05.000Z'),
  -- Cross-organization project 007 has a row: the read must still be refused.
  ('76000000-0000-4000-8000-000000000005', 'other-org', 'a1000000-0000-4000-8000-000000000007',
   'NEVER_VISIBLE', 'parity-opaque-fixture', 'both', 'fixture-other', 'fixture-other',
   '2026-01-01T00:00:06.000Z', '2026-01-01T00:00:06.000Z'),
  -- Project 001 (local) with a row keyed by its uppercase spelling: a lowercase read must not see it.
  ('76000000-0000-4000-8000-000000000006', 'local', 'A1000000-0000-4000-8000-000000000001',
   'UPPER_KEY_ONLY', 'parity-opaque-fixture', 'runtime', 'fixture-user', 'fixture-user',
   '2026-01-01T00:00:07.000Z', '2026-01-01T00:00:07.000Z')
ON CONFLICT (id) DO UPDATE SET
  org_id = EXCLUDED.org_id, project_id = EXCLUDED.project_id, name = EXCLUDED.name,
  value = EXCLUDED.value, applies_to = EXCLUDED.applies_to, created_by = EXCLUDED.created_by,
  updated_by = EXCLUDED.updated_by, created_at = EXCLUDED.created_at, updated_at = EXCLUDED.updated_at;

COMMIT;
SQL
}
