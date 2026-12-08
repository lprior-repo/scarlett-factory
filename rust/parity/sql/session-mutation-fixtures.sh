# Verbatim SQL from session-mutation-fixtures.sql. Usage: . sql/session-mutation-fixtures.sh; session_mutation_fixtures_sql | psql ...
session_mutation_fixtures_sql() {
  sed "s|\${SCARLETT_PARITY_DB:-scarlett_rust_parity}|${SCARLETT_PARITY_DB:-scarlett_rust_parity}|g" <<'SQL'
-- Synthetic ownership-lock rows used by the session-mutation oracle replay.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DO $$
BEGIN
  IF current_database() <> '${SCARLETT_PARITY_DB:-scarlett_rust_parity}'
     OR NOT EXISTS (SELECT 1 FROM source_control_sessions WHERE session_id = 'parity-title-other-user')
     OR NOT EXISTS (SELECT 1 FROM source_control_sessions WHERE session_id = 'parity-title-main') THEN
    RAISE EXCEPTION 'load session-title-fixtures.sql in the disposable parity database first';
  END IF;
END $$;
DELETE FROM factory_run_bindings WHERE id IN (
  '76600000-0000-4000-8000-000000000003',
  '76600000-0000-4000-8000-000000000004'
);
INSERT INTO factory_run_bindings (
  id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
  session_id, branch, status, created_at
) VALUES (
  '76600000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000012',
  '72100000-0000-4000-8000-000000000001','builder','parity-title-other-user',
  'a1000000-0000-4000-8000-000000000012','parity-title-other-user','fixture/owner-denied',
  'revoked','2026-01-01T00:00:00Z'
), (
  '76600000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000012',
  '72100000-0000-4000-8000-000000000001','builder','parity-title-main',
  'a1000000-0000-4000-8000-000000000012','parity-title-main','fixture/visibility-denied',
  'revoked','2026-01-01T00:00:00Z'
);
COMMIT;
SQL
}
