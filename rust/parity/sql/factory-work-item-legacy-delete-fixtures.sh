# Verbatim SQL from factory-work-item-legacy-delete-fixtures.sql. Usage: . sql/factory-work-item-legacy-delete-fixtures.sh; factory_work_item_legacy_delete_fixtures_sql | psql ...
factory_work_item_legacy_delete_fixtures_sql() {
  cat <<'SQL'
-- Legacy-mode DELETE fixture, used only in the disposable replay database.
BEGIN;
INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES ('a1000000-0000-4000-8000-000000000001', 'local', 'local', 'legacy work item fixture',
        'org', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;
DELETE FROM audit_events WHERE action = 'factory.work_item.deleted'
  AND targets->0->>'id' = 'd5000000-0000-4000-8000-000000000021';
DELETE FROM audit_events WHERE action = 'factory.work_item.updated'
  AND targets->0->>'id' = 'd5000000-0000-4000-8000-000000000031';
DELETE FROM audit_events WHERE action = 'factory.work_item.updated'
  AND targets->0->>'id' = 'd5000000-0000-4000-8000-000000000051';
DELETE FROM factory_work_item_subscriptions WHERE work_item_id IN (
  'd5000000-0000-4000-8000-000000000021', 'd5000000-0000-4000-8000-000000000022');
DELETE FROM work_items WHERE id IN (
  'd5000000-0000-4000-8000-000000000021', 'd5000000-0000-4000-8000-000000000022',
  'd5000000-0000-4000-8000-000000000031', 'd5000000-0000-4000-8000-000000000041',
  'd5000000-0000-4000-8000-000000000051', 'd5000000-0000-4000-8000-000000000061',
  'd5000000-0000-4000-8000-000000000071');
INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES
  ('d5000000-0000-4000-8000-000000000021', 'local', 'a1000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy delete target', NULL, '["planning"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-10T00:00:00Z', '2026-01-10T00:00:00Z'),
  ('d5000000-0000-4000-8000-000000000022', 'local', 'a1000000-0000-4000-8000-000000000001',
   'review', NULL, NULL, 'd5000000-0000-4000-8000-000000000021', 'Legacy Review child', NULL,
   '["review"]', '[]', '{}', '{}', NULL, 1, 'local', '2026-01-11T00:00:00Z', '2026-01-11T00:00:00Z'),
  ('d5000000-0000-4000-8000-000000000031', 'local', 'a1000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy patch card', 'before', '["planning"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-12T00:00:00Z', '2026-01-12T00:00:00Z'),
  ('d5000000-0000-4000-8000-000000000041', 'local', 'a1000000-0000-4000-8000-000000000001',
   NULL, '{"type":"pull-request","integrationId":"github","externalId":"github:parity:pull-request:41","url":"https://example.invalid/pr/41"}',
   NULL, NULL, 'Legacy boardless PR', NULL, '["review"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-13T00:00:00Z', '2026-01-13T00:00:00Z'),
  ('d5000000-0000-4000-8000-000000000051', 'local', 'a1000000-0000-4000-8000-000000000009',
   'work', NULL, NULL, NULL, 'Legacy card without project', 'before', '["intake"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-14T00:00:00Z', '2026-01-14T00:00:00Z'),
  ('d5000000-0000-4000-8000-000000000061', 'local', 'a1000000-0000-4000-8000-000000000001',
   NULL, '{"type":"pull-request","integrationId":"custom-tracker","externalId":"custom:parity:pull-request:17","url":"https://example.invalid/pr/17"}',
   NULL, NULL, 'Legacy custom open PR', NULL, '["review"]', '[]', '{}', '{"number":17,"state":"open"}',
   NULL, 1, 'local', '2026-01-15T00:00:00Z', '2026-01-15T00:00:00Z'),
  ('d5000000-0000-4000-8000-000000000071', 'local', 'a1000000-0000-4000-8000-000000000001',
   NULL, '{"type":"pull-request","integrationId":"custom-tracker","externalId":"custom:parity:pull-request:17","url":"https://example.invalid/pr/17"}',
   NULL, NULL, 'Legacy custom closed PR', NULL, '["review"]', '[]', '{}', '{"number":17,"state":"closed"}',
   NULL, 1, 'local', '2026-01-16T00:00:00Z', '2026-01-16T00:00:00Z');
COMMIT;
SQL
}
