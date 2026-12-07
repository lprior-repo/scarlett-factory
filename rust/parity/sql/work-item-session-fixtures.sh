# Verbatim SQL from work-item-session-fixtures.sql. Usage: . sql/work-item-session-fixtures.sh; work_item_session_fixtures_sql | psql ...
work_item_session_fixtures_sql() {
  cat <<'SQL'
-- Independent disposable project: relationship shapes do not change unstarted counts elsewhere.
BEGIN;
INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
VALUES ('a1000000-0000-4000-8000-000000000031', 'local', 'local', 'Session scope fixtures',
        '2026-02-01T00:00:00Z', '2026-02-01T00:00:00Z', '2026-02-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('71200000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       'local', 'a1000000-0000-4000-8000-000000000031', title,
       '2026-02-01T00:00:00Z', '2026-02-01T00:00:00Z'
FROM (VALUES
  (1, 'Target session'), (2, 'Parent'), (3, 'Child'), (4, 'Grandchild'),
  (5, 'Unlinked GitHub PR'), (6, 'Explicitly linked GitLab MR'), (7, 'Closed issue'),
  (8, 'Holder of a PR closing the target'), (9, 'Other author on the shared branch'),
  (10, 'Second issue closed by another card'), (11, 'Session on GitLab MR'),
  (12, 'Author of GitLab MR'), (13, 'Noncanonical integration'), (14, 'Other PR on reverse branch'),
  (15, 'Issue metadata is not a closing PR'), (16, 'Legacy session value')
) AS scenarios(n, title)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, parent_board_item_id,
  board, stages, stage_history, sessions, created_by, created_at, updated_at)
SELECT ('72200000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       'local', 'a1000000-0000-4000-8000-000000000031', '71200000-0000-4000-8000-' || lpad(n::text, 12, '0'),
       ('72200000-0000-4000-8000-' || lpad(parent::text, 12, '0'))::uuid,
       'work', '["intake"]', '[]',
       CASE
         WHEN n = 16 THEN '{"planning":"stored-as-a-string"}'::json
         WHEN session_id IS NULL THEN '{}'::json
         ELSE json_build_object('planning', json_build_object('sessionId', session_id, 'branch', branch, 'threadId', 'thread-' || n))
       END,
       'local', '2026-02-01T00:00:00Z', '2026-02-01T00:00:00Z'
FROM (VALUES
  (1, 2, 'target/session', 'feature/shared'), (2, NULL, NULL, NULL),
  (3, 1, NULL, NULL), (4, 3, NULL, NULL), (5, NULL, NULL, NULL), (6, 2, NULL, NULL),
  (7, NULL, NULL, NULL), (8, NULL, NULL, NULL), (9, NULL, 'other author', 'feature/shared'),
  (10, NULL, NULL, NULL), (11, NULL, 'merge-request', 'feature/mr-runtime'),
  (12, NULL, 'gitlab author', 'feature/reverse'), (13, NULL, NULL, NULL),
  (14, NULL, NULL, NULL), (15, NULL, NULL, NULL), (16, NULL, NULL, NULL)
) AS scenarios(n, parent, session_id, branch)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
  provider, integration_id, source_type, external_id, labels, role, metadata, created_at, updated_at)
SELECT ('73200000-0000-4000-8000-' || lpad(id::text, 12, '0'))::uuid,
       'local', 'a1000000-0000-4000-8000-000000000031', '71200000-0000-4000-8000-' || lpad(card::text, 12, '0'),
       provider, integration, kind, kind || ':session-case-' || id, '[]', role, metadata::json,
       '2026-02-01T00:00:00Z', '2026-02-01T00:00:00Z'
FROM (VALUES
  (1, 1, 'github', 'github', 'issue', 'origin', '{}'),
  (2, 1, 'github', 'github', 'pull-request', 'attached',
    '{"closesWorkItemIds":["72200000-0000-4000-8000-000000000007","72200000-0000-4000-8000-000000000007","72200000-0000-4000-8000-000000000001",42,"missing"]}'),
  (3, 5, 'github', 'github', 'pull-request', 'origin', '{"headBranch":"feature/shared"}'),
  (4, 6, 'gitlab', 'gitlab', 'pull-request', 'origin', '{"headBranch":"feature/shared"}'),
  (5, 8, 'gitlab', 'gitlab', 'pull-request', 'origin',
    '{"closesWorkItemIds":["72200000-0000-4000-8000-000000000001","72200000-0000-4000-8000-000000000010"]}'),
  (6, 11, 'gitlab', 'gitlab', 'pull-request', 'origin', '{"headBranch":"feature/reverse"}'),
  (7, 13, 'github', 'parity-github', 'pull-request', 'origin', '{"headBranch":"feature/shared"}'),
  (8, 14, 'github', 'github', 'pull-request', 'origin', '{"headBranch":"feature/reverse"}'),
  (9, 15, 'github', 'github', 'issue', 'origin', '{"closesWorkItemIds":["72200000-0000-4000-8000-000000000001"]}')
) AS scenarios(id, card, provider, integration, kind, role, metadata)
ON CONFLICT (id) DO NOTHING;
COMMIT;
SQL
}
