# Verbatim SQL from work-item-cursor-fixtures.sql. Usage: . sql/work-item-cursor-fixtures.sh; work_item_cursor_fixtures_sql | psql ...
work_item_cursor_fixtures_sql() {
  cat <<'SQL'
-- Repeatable cursor seed for the isolated work-item replay.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
\set project 'a1000000-0000-4000-8000-000000000032'
INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
VALUES (:'project', 'local', 'local', 'Board cursor fixtures', '2026-02-01', '2026-02-01', '2026-02-01')
ON CONFLICT (id) DO NOTHING;
DELETE FROM factory_work_item_sources WHERE org_id = 'local' AND factory_project_id = :'project';
DELETE FROM factory_board_item_tombstones WHERE org_id = 'local' AND factory_project_id = :'project';
DELETE FROM factory_board_items WHERE org_id = 'local' AND factory_project_id = :'project';
DELETE FROM factory_work_items WHERE org_id = 'local' AND factory_project_id = :'project';

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('71300000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, 'local', :'project',
       'Cursor fixture ' || n, '2026-02-01', '2026-02-01'
FROM generate_series(1, 5) n;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
   stage_history, sessions, created_by, created_at, updated_at, changed_at)
SELECT ('72300000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, 'local', :'project',
       '71300000-0000-4000-8000-' || lpad(n::text, 12, '0'), 'work', '["intake"]', '[]',
       CASE WHEN n = 3 THEN '{"planning":{"sessionId":"cursor-session"}}' ELSE '{}' END::json,
       'local', '2026-02-01', '2026-02-01', CASE n WHEN 1 THEN timestamp '2026-02-01' END
FROM generate_series(1, 5) n;
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
   integration_id, source_type, workspace_id, external_id, url, labels, role, created_at, updated_at)
VALUES ('73300000-0000-4000-8000-000000000001', 'local', :'project',
    '71300000-0000-4000-8000-000000000001', 'github', 'parity-github', 'issue', 'dept',
    'issue:dept:cursor-source', 'https://github.com/acme/parity/issues/32', '[]', 'attached', '2026-02-01', '2026-02-01');
-- One already-removed card and one still live. The latter must never be sent as removed.
INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id, deleted_at)
VALUES ('72300000-0000-4000-8000-000000000007', 'local', :'project', '2026-02-01'),
       ('72300000-0000-4000-8000-000000000003', 'local', :'project', '2026-02-01');
INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at)
VALUES ('74300000-0000-4000-8000-000000000032', 'local', :'project', 'cursor-seed', '2026-02-01')
ON CONFLICT (org_id, factory_project_id) DO UPDATE SET version = excluded.version, updated_at = excluded.updated_at;
COMMIT;
SQL
}
