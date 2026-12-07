# Verbatim SQL from work-item-scopes-fixtures.sql. Usage: . sql/work-item-scopes-fixtures.sh; work_item_scopes_fixtures_sql | psql ...
work_item_scopes_fixtures_sql() {
  cat <<'SQL'
-- Run after project-storage-fixtures.sql in the disposable lab only.
BEGIN;
WITH cases(n, work_id) AS (
  SELECT n, ('71100000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid
  FROM generate_series(1, 52) n
)
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT work_id, 'local', 'a1000000-0000-4000-8000-000000000001',
       CASE n WHEN 1 THEN 'Résumé queue origin' WHEN 2 THEN 'Résumé queue twin'
              ELSE 'Scoped batch card' END,
       '2026-02-05T10:00:00Z', '2026-02-05T10:00:00Z'
FROM cases ON CONFLICT (id) DO NOTHING;

WITH cases(n, suffix) AS (
  SELECT n, lpad(n::text, 12, '0') FROM generate_series(1, 52) n
)
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                                stage_history, sessions, created_by, created_at, updated_at, metadata)
SELECT ('72100000-0000-4000-8000-' || suffix)::uuid, 'local',
       'a1000000-0000-4000-8000-000000000001', '71100000-0000-4000-8000-' || suffix,
       'work', '["intake"]', '[]', '{}', 'local', '2026-02-05T10:00:00Z',
       CASE n WHEN 1 THEN '2026-02-05T11:00:00.000900Z' WHEN 2 THEN '2026-02-05T11:00:00.000100Z'
              ELSE '2026-02-05T10:00:00Z' END::timestamp,
       json_build_object('cardNumber', n)
FROM cases ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
  provider, integration_id, source_type, workspace_id, external_id, key, url, labels, role,
  metadata, created_at, updated_at)
VALUES
  ('73100000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71100000-0000-4000-8000-000000000001', 'github', 'parity-github', 'issue', 'dept',
   'issue:dept:scoped-origin-11', 'acme/parity#11', 'https://github.com/acme/parity/issues/11',
   '[]', 'origin', '{"number":11}', '2026-02-05T10:00:00Z', '2026-02-05T10:00:00Z'),
  ('73100000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71100000-0000-4000-8000-000000000001', 'github', 'parity-github', 'pull-request', 'dept',
   'pull-request:dept:scoped-attached-129', 'acme/parity#129', 'https://github.com/acme/parity/pull/129',
   '[]', 'attached', '{"headBranch":"feature/scoped-branch"}', '2026-02-05T10:01:00Z', '2026-02-05T10:01:00Z')
ON CONFLICT (id) DO NOTHING;
COMMIT;
SQL
}
