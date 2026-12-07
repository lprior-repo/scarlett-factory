# Verbatim SQL from work-item-filter-options-fixtures.sql. Usage: . sql/work-item-filter-options-fixtures.sh; work_item_filter_options_fixtures_sql | psql ...
work_item_filter_options_fixtures_sql() {
  cat <<'SQL'
-- Dedicated board for filter menus. Load only after disposable storage is initialized.
BEGIN;
\set project 'a1000000-0000-4000-8000-000000000042'
INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
VALUES (:'project', 'local', 'local', 'Filter options fixtures', '2026-02-01', '2026-02-01', '2026-02-01')
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('71500000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       'local', :'project', title, '2026-02-01', '2026-02-01'
FROM (VALUES (1, 'Manual'), (2, 'Linear'), (3, 'GitLab MR'), (4, 'GitHub issue'), (5, 'GitHub PR')) AS cases(n, title)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, metadata, created_by, created_at, updated_at, changed_at)
SELECT ('72500000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       'local', :'project', '71500000-0000-4000-8000-' || lpad(n::text, 12, '0'),
       'work', '["intake"]', history::json, sessions::json, metadata::json, actor,
       '2026-02-01', '2026-02-01', '2026-02-01'
FROM (VALUES
  (1, '[{"stage":"intake","enteredAt":"2026-02-01T00:00:00Z","by":"same-actor","exitedBy":"agent:excluded"}]',
   '{"planning":{"sessionId":"filter-session","startedBy":"\ue000"}}',
   '{"labels":["z-last","Café","beta","","a_b",7],"author":"not-a-provider-person"}', '😀'),
  (2, '[]', '{}', '{}', 'factory-tool-result-rule'),
  (3, '[]', '{}', '{}', 'same-actor'),
  (4, '[]', '{}', '{}', 'factory-project:excluded'),
  (5, '[]', '{}', '{"labels":["not-the-origin-label"], "requestedReviewers":["not-the-origin-reviewer"]}', 'github:excluded')
) AS cases(n, history, sessions, metadata, actor)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
  integration_id, source_type, external_id, labels, author, role, metadata, created_at, updated_at)
SELECT ('73500000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       'local', :'project', '71500000-0000-4000-8000-' || lpad(LEAST(n, 5)::text, 12, '0'),
       provider, provider, kind, kind || ':filter-options-' || n, labels::json, author,
       role, metadata::json, '2026-02-01', '2026-02-01'
FROM (VALUES
  (2, 'linear', 'issue', '["beta","Beta"]', 'author-source-column', 'origin',
   '{"creator":"  Zoë  ","linearCreator":"not-the-primary-creator","linearAssignee":"Sam"}'),
  (3, 'gitlab', 'pull-request', '["alpha","Café"]', 'Sam', 'origin',
   '{"requestedReviewers":[" Élodie ",0,"  ","Sam"]}'),
  (4, 'github', 'issue', '["beta","café"]', 'Alice', 'origin',
   '{"requestedReviewers":["not-a-reviewer-on-issues"],"assignees":["  ada ", null]}'),
  (5, 'github', 'pull-request', '["Cafe\u0301","beta","A-B"]', 'aLiCe', 'origin',
   '{"author":"not-the-source-column","labels":["not-the-source-label-column"],"assignees":["ALICE"," Bob ","\ufeff"],"assignee":"ada","requestedReviewers":["Zoë"]}'),
  (6, 'github', 'pull-request', '["not-the-attached-label"]', 'not-the-attached-author', 'attached', '{}')
) AS cases(n, provider, kind, labels, author, role, metadata)
ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at)
VALUES ('74500000-0000-4000-8000-000000000042', 'local', :'project', 'filter-seed', '2026-02-01')
ON CONFLICT (org_id, factory_project_id) DO NOTHING;
COMMIT;
SQL
}
