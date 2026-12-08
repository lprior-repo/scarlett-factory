# Verbatim SQL for the dry-run starter replay. Usage: . sql/work-item-starters-legacy-fixtures.sh; work_item_starters_legacy_fixtures_sql | psql ...
work_item_starters_legacy_fixtures_sql() {
  cat <<'SQL'
-- Legacy-mode GET /work-items/starters coverage (MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run).
-- Cards live in the legacy work_items table; the project is dedicated to this replay.
BEGIN;
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-legacy-starters-%';
DELETE FROM work_items WHERE id::text LIKE 'd6100000-0000-4000-8000-%';

INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES ('d6000000-0000-4000-8000-000000000001', 'local', 'local', 'Legacy starter counts',
        'org', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;

INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES
  ('d6100000-0000-4000-8000-000000000001', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy planning card', NULL, '["planning"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-10T00:00:00Z', '2026-01-10T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000002', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy review card', NULL, '["review"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-11T00:00:00Z', '2026-01-11T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000003', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy untriaged card', NULL, '["intake"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-12T00:00:00Z', '2026-01-12T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000004', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy bug card', NULL, '["planning"]', '[]', '{}', '{}',
   'bug', 1, 'local', '2026-01-13T00:00:00Z', '2026-01-13T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000005', 'local', 'd6000000-0000-4000-8000-000000000001',
   'review', NULL, NULL, NULL, 'Legacy retired review card', NULL, '["review"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-14T00:00:00Z', '2026-01-14T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000006', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', '{"type":"pull-request","integrationId":"github","externalId":"github:parity:pull-request:legacy-6","url":"https://example.invalid/pr/legacy-6"}',
   NULL, NULL, 'Legacy open PR card', NULL, '["review"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z');

INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, failure_code, available_at, created_at, updated_at)
VALUES
  ('d6400000-0000-4000-8000-000000000001', 'local', 'd6000000-0000-4000-8000-000000000001', 'legacy-starter-page',
   'd6100000-0000-4000-8000-000000000001', 'parity-legacy-starters-1', '[]',
   '{"type":"transition","board":"work","stage":"planning"}', 'failed', 1, 1, 'run_failed',
   now() + interval '1 day', '2026-12-02T00:00:00Z', '2026-12-02T00:00:00Z'),
  ('d6400000-0000-4000-8000-000000000002', 'local', 'd6000000-0000-4000-8000-000000000001', 'legacy-starter-page',
   'd6100000-0000-4000-8000-000000000002', 'parity-legacy-starters-2', '[]',
   '{"type":"transition","board":"work","stage":"planning"}', 'proposed', 0, 0, NULL,
   now() + interval '1 day', '2026-12-03T00:00:00Z', '2026-12-03T00:00:00Z');
COMMIT;
SQL
}
