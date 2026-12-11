# Verbatim SQL for the dry-run automation-run replay. Usage: . sql/automation-run-legacy-fixtures.sh; automation_run_legacy_fixtures_sql | psql ...
automation_run_legacy_fixtures_sql() {
  cat <<'SQL'
-- Legacy-mode POST /automation-runs coverage (MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run).
-- Cards live in the legacy work_items table; the project is dedicated to this replay.
BEGIN;
DELETE FROM audit_events WHERE metadata::jsonb->>'requestId' LIKE '8b000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (SELECT id::text FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%');
DELETE FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE work_item_id::text LIKE 'd6200000-0000-4000-8000-%';
DELETE FROM work_items WHERE id::text LIKE 'd6200000-0000-4000-8000-%';

INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES ('d6000000-0000-4000-8000-000000000002', 'local', 'local', 'Legacy automation run',
        'org', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;

INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES
  ('d6200000-0000-4000-8000-000000000001', 'local', 'd6000000-0000-4000-8000-000000000002',
   'work', NULL, NULL, NULL, 'Legacy automation primary', NULL, '["planning"]', '[]', '{}', '{}',
   NULL, 2, 'local', '2026-01-10T00:00:00Z', '2026-01-10T00:00:00Z'),
  ('d6200000-0000-4000-8000-000000000002', 'local', 'd6000000-0000-4000-8000-000000000002',
   'work', NULL, NULL, NULL, 'Legacy automation collision', NULL, '["planning"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-11T00:00:00Z', '2026-01-11T00:00:00Z'),
  ('d6200000-0000-4000-8000-000000000003', 'local', 'd6000000-0000-4000-8000-000000000002',
   'oracle', NULL, NULL, NULL, 'Legacy unseated board card', NULL, '["planning"]', '[]', '{}', '{}',
   NULL, 2, 'local', '2026-01-12T00:00:00Z', '2026-01-12T00:00:00Z');
COMMIT;
SQL
}
