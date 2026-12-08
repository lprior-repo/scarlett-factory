# Verbatim SQL from factory-session-reads-project-fixtures.sql. Usage: . sql/factory-session-reads-project-fixtures.sh; factory_session_reads_project_fixtures_sql | psql ...
factory_session_reads_project_fixtures_sql() {
  sed "s|\${SCARLETT_PARITY_DB:-scarlett_rust_parity}|${SCARLETT_PARITY_DB:-scarlett_rust_parity}|g" <<'SQL'
-- Disposable local-profile session-list subscription fixture.
BEGIN;
DO $$
BEGIN
  IF current_database() <> '${SCARLETT_PARITY_DB:-scarlett_rust_parity}'
     OR NOT EXISTS (SELECT 1 FROM source_control_sessions WHERE session_id = 'scarlett-session-linked-owner') THEN
    RAISE EXCEPTION 'load project-storage-fixtures.sql and session-storage-fixtures.sql first';
  END IF;
END $$;
DELETE FROM factory_work_item_subscriptions WHERE id = 'd7e00000-0000-4000-8000-000000000001';
INSERT INTO factory_work_item_subscriptions
  (id, org_id, factory_project_id, work_item_id, session_id, thread_id, resource_id, user_id, reason, created_at)
VALUES
  ('d7e00000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
   'session-reads-work-item', 'scarlett-session-linked-owner', 'scarlett-session-linked-owner',
   'local', 'local', 'manual', '2026-02-02T00:00:00Z');
COMMIT;
SQL
}
