# Verbatim SQL from factory-work-item-patch-fixtures.sql. Usage: . sql/factory-work-item-patch-fixtures.sh; factory_work_item_patch_fixtures_sql | psql ...
factory_work_item_patch_fixtures_sql() {
  cat <<'SQL'
-- Only for the isolated, vendor-initialized Scarlett replay database.
BEGIN;
DELETE FROM audit_events WHERE org_id = 'local' AND action = 'factory.work_item.updated'
  AND targets::jsonb @> '[{"type":"work_item"}]'
  AND (targets::jsonb -> 0 ->> 'id') IN (
    '72000000-0000-4000-8000-000000000011', '72000000-0000-4000-8000-000000000012');
DELETE FROM factory_work_item_sources WHERE id = '73000000-0000-4000-8000-000000000011';
DELETE FROM factory_board_items WHERE id IN (
  '72000000-0000-4000-8000-000000000011', '72000000-0000-4000-8000-000000000012',
  '72000000-0000-4000-8000-00000000001a', '72000000-0000-4000-8000-00000000001b',
  '72000000-0000-4000-8000-00000000001c');
DELETE FROM factory_work_items WHERE id IN (
  '71000000-0000-4000-8000-000000000011', '71000000-0000-4000-8000-000000000012',
  '71000000-0000-4000-8000-00000000001a', '71000000-0000-4000-8000-00000000001b',
  '71000000-0000-4000-8000-00000000001c');
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, description, created_at, updated_at)
VALUES
  ('71000000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000001',
   'Manual patch card', 'Before', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00'),
  ('71000000-0000-4000-8000-000000000012', 'local', 'a1000000-0000-4000-8000-000000000001',
   'Sourced patch card', 'Source description', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
  sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
VALUES
  ('72000000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000011', 'work', '["planning"]', '[]',
   '{"planning":{"sessionId":"old-session","branch":"before","threadId":"thread-before","startedBy":"local"}}',
   '{"untouched":true,"keep":"old","factoryPullRequestReconciliation":"open"}',
   7, 'local', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00'),
  ('72000000-0000-4000-8000-000000000012', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000012', 'work', '["planning"]', '[]', '{}', '{"keep":true}',
   3, 'local', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00');
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
  integration_id, source_type, external_id, source_key, labels, metadata, role, synced_at, created_at, updated_at)
VALUES ('73000000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000001',
  '71000000-0000-4000-8000-000000000012', 'github', 'github', 'issue', 'issue:patch-source',
  'github:issue:patch-source', '["test"]', '{"author":"fixture"}', 'origin',
  '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00');
-- Two cards already in a malformed loop, and a valid card in another local project.
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('71000000-0000-4000-8000-00000000001' || suffix)::uuid, 'local',
       'a1000000-0000-4000-8000-00000000000' || project, title,
       '2026-01-09T00:00:00Z'::timestamptz, '2026-01-09T00:00:00Z'::timestamptz
FROM (VALUES ('a','1','Existing loop A'), ('b','1','Existing loop B'), ('c','2','Other project card'))
     AS fixture (suffix, project, title);
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, parent_board_item_id,
  board, stages, stage_history, sessions, revision, created_by, created_at, updated_at, changed_at)
SELECT ('72000000-0000-4000-8000-00000000001' || suffix)::uuid, 'local',
       'a1000000-0000-4000-8000-00000000000' || project,
       '71000000-0000-4000-8000-00000000001' || suffix,
       '72000000-0000-4000-8000-00000000001' || parent,
       'work', '["planning"]'::jsonb, '[]'::jsonb, '{}'::jsonb, 1, 'local',
       '2026-01-09T00:00:00Z'::timestamptz, '2026-01-09T00:00:00Z'::timestamptz, '2026-01-09T00:00:00Z'::timestamptz
FROM (VALUES ('a','1','b'), ('b','1','a'), ('c','2',NULL)) AS fixture (suffix, project, parent);

-- Stable NULL-board fixtures for first assignment, late conflicts, and rollback.
DELETE FROM audit_events WHERE org_id = 'local' AND action = 'factory.work_item.updated'
  AND (targets::jsonb -> 0 ->> 'id') ~ '^72000000-0000-4000-8000-00000000002[1-6]$';
DELETE FROM factory_board_items WHERE org_id = 'local'
  AND id::text ~ '^72000000-0000-4000-8000-00000000002[1-6]$';
DELETE FROM factory_work_items WHERE org_id = 'local'
  AND id::text ~ '^71000000-0000-4000-8000-00000000002[1-6]$';
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, description, created_at, updated_at)
SELECT ('71000000-0000-4000-8000-00000000002' || suffix)::uuid, 'local',
       'a1000000-0000-4000-8000-00000000000' || CASE WHEN suffix = 3 THEN '2' ELSE '1' END,
       'Assignment fixture ' || suffix,
       'Before assignment', '2026-01-10', '2026-01-10'
FROM generate_series(1, 6) AS suffix;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
SELECT ('72000000-0000-4000-8000-00000000002' || fixture.suffix)::uuid, 'local',
       'a1000000-0000-4000-8000-00000000000' || CASE WHEN fixture.suffix = 3 THEN '2' ELSE '1' END,
       '71000000-0000-4000-8000-00000000002' || fixture.suffix,
       NULL, fixture.stages::jsonb, fixture.history::jsonb, '{}', '{}', 9, 'local',
       '2026-01-10', '2026-01-10', '2026-01-10'
FROM (VALUES
    (1, '["intake","triage"]', '[
       {"stage":"intake","enteredAt":"2026-01-01T00:00:00.000Z","by":"older"},
       {"stage":"intake","enteredAt":"2026-01-02T00:00:00.000Z","by":"recent"},
       {"stage":"triage","enteredAt":"2026-01-03T00:00:00.000Z","by":"triager"},
       {"stage":"intake","enteredAt":"2026-01-04T00:00:00.000Z","by":"closed","exitedAt":"2026-01-05T00:00:00.000Z","exitedBy":"seed"}]'),
    (2, '["intake"]', '[{"stage":"intake","enteredAt":"2026-01-01T00:00:00.000Z","by":"seed"}]'),
    (3, '["landing"]', '[{"stage":"landing","enteredAt":"2026-01-01T00:00:00.000Z","by":"seed"}]'),
    (4, '["intake"]', '[]'), (5, '["intake"]', '[]'), (6, '["intake"]', '[]')
) AS fixture (suffix, stages, history);

INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision,
  created_by, created_at, updated_by, updated_at)
VALUES ('8a000000-0000-4000-8000-000000000021', 'local', 'a1000000-0000-4000-8000-000000000002',
  'assignment-custom', 'Assignment Custom', 4, 1, 'local', '2026-01-10', 'local', '2026-01-10')
ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position,
  name, kind, runner, next_phases, auto_start)
VALUES
  ('8b000000-0000-4000-8000-000000000021', 'local', 'a1000000-0000-4000-8000-000000000002',
   'assignment-custom', 'landing', 0, 'Landing', 'resting', NULL, '["finished"]', false),
  ('8b000000-0000-4000-8000-000000000022', 'local', 'a1000000-0000-4000-8000-000000000002',
   'assignment-custom', 'finished', 1, 'Finished', 'terminal', NULL, '[]', false)
ON CONFLICT (id) DO NOTHING;

-- Provider metadata fixtures: attached predates origin, and its row must not change.
DELETE FROM audit_events WHERE org_id = 'local' AND action = 'factory.work_item.updated'
  AND (targets::jsonb -> 0 ->> 'id') ~ '^72000000-0000-4000-8000-00000000008[1-46-9a]$';
DELETE FROM factory_work_item_sources WHERE org_id = 'local'
  AND id::text ~ '^73000000-0000-4000-8000-00000000008[1-9a]$';
DELETE FROM factory_board_items WHERE org_id = 'local'
  AND id::text ~ '^72000000-0000-4000-8000-00000000008[1-46-9a]$';
DELETE FROM factory_work_items WHERE org_id = 'local'
  AND id::text ~ '^71000000-0000-4000-8000-00000000008[1-46-9a]$';
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, description, revision, created_at, updated_at)
SELECT ('71000000-0000-4000-8000-00000000008' || to_hex(n))::uuid, 'local',
  'a1000000-0000-4000-8000-000000000001', 'Metadata fixture ' || n, 'Before', 4, '2026-01-10', '2026-01-10'
FROM generate_series(1, 10) AS n WHERE n <> 5;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
SELECT ('72000000-0000-4000-8000-00000000008' || to_hex(n))::uuid, 'local',
  'a1000000-0000-4000-8000-000000000001', '71000000-0000-4000-8000-00000000008' || to_hex(n),
  'work', '["planning"]', '[]', '{}',
  CASE WHEN n = 1 THEN '{"keep":true,"opaque":"preserve","factoryPullRequestReconciliation":"open"}'::jsonb
       ELSE '{"keep":true}'::jsonb END,
  7, 'local', '2026-01-10', '2026-01-10', '2026-01-10'
FROM generate_series(1, 10) AS n WHERE n <> 5;
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
  integration_id, source_type, external_id, source_key, url, key, state, author, labels, metadata, role, revision,
  synced_at, created_at, updated_at)
SELECT ('73000000-0000-4000-8000-00000000008' || to_hex(n))::uuid, 'local',
  'a1000000-0000-4000-8000-000000000001', '71000000-0000-4000-8000-00000000008' || to_hex(work),
  provider, provider, kind, kind || ':patch-' || n, provider || ':' || kind || ':patch-' || n,
  url, key, state, author, '["old"]', metadata::jsonb, role, 3,
  '2026-01-10', CASE WHEN role = 'attached' THEN '2026-01-09' ELSE '2026-01-10' END::timestamptz, '2026-01-10'
FROM (VALUES
  (1, 1, 'github', 'issue', 'https://github.com/acme/app/issues/8#comment', 'stored-key',
    'raw-state', 'raw-author',
    '{"labels":["old"],"githubIssueNumber":8,"state":"open","author":"octocat","opaque":"preserve","externalSourceMissingAt":"saved"}', 'origin'),
  (2, 2, 'gitlab', 'issue', 'https://gitlab.example/group/sub/project/-/work_items/3', 'group/sub/project#3',
    'opened', 'gitlab-user', '{"labels":["old"],"gitlabIssueIid":3,"state":"opened","author":"gitlab-user"}', 'origin'),
  (3, 3, 'github', 'pull-request', NULL, '#2', NULL, NULL,
    '{"githubPullRequestNumber":2,"labels":["old"]}', 'origin'),
  (4, 4, 'gitlab', 'pull-request', 'https://gitlab.example/group/sub/project/-/merge_requests/7/diffs',
    'stored-mr-key', 'opened', NULL, '{"gitlabMergeRequestIid":7,"state":"opened","labels":["old"]}', 'origin'),
  (5, 1, 'gitlab', 'issue', NULL, 'attached-key', 'closed', 'attached-author',
    '{"identifier":"attached-key","labels":["old"],"sentinel":"unchanged"}', 'attached'),
  (6, 6, 'jira', 'issue', NULL, 'ENG-3', 'open', 'old-author',
    '{"identifier":"ENG-3","key":"ENG-3","state":"open","author":"old-author","labels":["old"]}', 'origin'),
  (7, 7, 'linear', 'issue', NULL, 'APP-8', 'open', 'old-author',
    '{"identifier":"APP-8","linearState":"open","author":"old-author","labels":["old"]}', 'origin'),
  (8, 8, 'incidentio', 'incident', NULL, 'INC-6', 'open', 'old-author',
    '{"identifier":"INC-6","incidentioState":"open","author":"old-author","source":"initial","labels":["old"]}', 'origin'),
  (9, 9, 'github', 'slack-thread', NULL, 'unchanged-key', 'unchanged-state', 'old-author',
    '{"state":"old","author":"old-author","labels":["old"]}', 'origin'),
  (10, 10, 'fixture-custom', 'issue', NULL, 'CUSTOM-1', 'open', 'old-author',
    '{"identifier":"CUSTOM-1","state":"open","author":"old-author","labels":["old"]}', 'attached')
) AS fixture(n, work, provider, kind, url, key, state, author, metadata, role);
COMMIT;
SQL
}
