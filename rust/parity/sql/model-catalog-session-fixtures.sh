# Verbatim SQL from model-catalog-session-fixtures.sql. Usage: . sql/model-catalog-session-fixtures.sh; model_catalog_session_fixtures_sql | psql ...
model_catalog_session_fixtures_sql() {
  cat <<'SQL'
-- Applied only after the catalog recorder checks its disposable loopback database.
BEGIN;

INSERT INTO user_default_models (id, org_id, user_id, model_id, thinking_level, updated_at) VALUES
  ('76110000-0000-4000-8000-000000000001', 'local', 'peer-user', 'peer/legacy', 'invalid', '2026-02-01T00:00:00Z');

-- Historical, ambiguous and orphaned bindings exercise billing policy, not run authority.
INSERT INTO factory_run_bindings (
  id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
  session_id, branch, status, created_at
) VALUES
  ('76120000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
   '76130000-0000-4000-8000-000000000001', 'builder', 'catalog-run', 'local',
   'scarlett-session-linked-owner', 'catalog/run', 'revoked', '2026-02-01T00:00:00Z'),
  ('76120000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
   '76130000-0000-4000-8000-000000000001', 'builder', 'catalog-run', 'local',
   'scarlett-session-linked-owner', 'catalog/run', 'revoked', '2026-02-02T00:00:00Z'),
  ('76120000-0000-4000-8000-000000000003', 'other-org', 'a1000000-0000-4000-8000-000000000007',
   '76130000-0000-4000-8000-000000000002', 'builder', 'catalog-run', 'local',
   'scarlett-session-linked-owner', 'catalog/run-foreign', 'revoked', '2026-02-01T00:00:00Z'),
  ('76120000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000003',
   '76130000-0000-4000-8000-000000000003', 'builder', 'catalog-override', 'local',
   'scarlett-session-linked-owner', 'catalog/override', 'revoked', '2026-02-01T00:00:00Z'),
  ('76120000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000001',
   '76130000-0000-4000-8000-000000000004', 'builder', 'catalog-ambiguous', 'local',
   'scarlett-session-linked-owner', 'catalog/ambiguous-one', 'revoked', '2026-02-01T00:00:00Z'),
  ('76120000-0000-4000-8000-000000000006', 'local', 'a1000000-0000-4000-8000-000000000003',
   '76130000-0000-4000-8000-000000000005', 'builder', 'catalog-ambiguous', 'local',
   'scarlett-session-linked-owner', 'catalog/ambiguous-two', 'revoked', '2026-02-02T00:00:00Z'),
  ('76120000-0000-4000-8000-000000000007', 'local', 'a1000000-0000-4000-8000-000000000003',
   '76130000-0000-4000-8000-000000000006', 'builder', 'catalog-orphan', 'local',
   'catalog-orphan', 'catalog/orphan', 'revoked', '2026-02-01T00:00:00Z');

COMMIT;
SQL
}
