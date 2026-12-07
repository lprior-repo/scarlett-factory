# Verbatim SQL from board-phases-fixtures.sql. Usage: . sql/board-phases-fixtures.sh; board_phases_fixtures_sql | psql ...
board_phases_fixtures_sql() {
  cat <<'SQL'
-- Synthetic-only fixture for the board phases parity oracle. Run only in the disposable parity DB.
BEGIN;
DELETE FROM factory_board_items WHERE factory_project_id = 'e3300000-0000-4000-8000-000000000001';
DELETE FROM factory_work_item_sources WHERE factory_project_id = 'e3300000-0000-4000-8000-000000000001';
DELETE FROM factory_work_items WHERE factory_project_id = 'e3300000-0000-4000-8000-000000000001';
DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = 'e3300000-0000-4000-8000-000000000001' AND board_key IN ('oracle', 'trust-oracle', 'people-oracle');
DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id = 'e3300000-0000-4000-8000-000000000001' AND board_key IN ('oracle', 'trust-oracle', 'people-oracle');
DELETE FROM factory_board_definition_versions WHERE org_id = 'local' AND factory_project_id = 'e3300000-0000-4000-8000-000000000001';
DELETE FROM factory_projects WHERE id = 'e3300000-0000-4000-8000-000000000001';
INSERT INTO factory_projects (id, org_id, created_by, name, auto_run_enabled, self_review_enabled, created_at, updated_at)
VALUES ('e3300000-0000-4000-8000-000000000001', 'local', 'local', 'Synthetic board phases oracle', false, true,
        '2026-02-01T00:00:00Z', '2026-02-01T00:00:00Z');
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES
 ('e3300000-0000-4000-8000-000000000011', 'local', 'e3300000-0000-4000-8000-000000000001', 'oracle', 'Oracle fixture', 0, 1,
  'local', '2026-02-01T00:00:00Z', 'local', '2026-02-01T00:00:00Z'),
 ('e3300000-0000-4000-8000-000000000012', 'local', 'e3300000-0000-4000-8000-000000000001', 'trust-oracle', 'Trust stamps oracle fixture', 1, 1,
  'local', '2026-02-01T00:00:00Z', 'local', '2026-02-01T00:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES
 ('e3300000-0000-4000-8000-000000000021', 'local', 'e3300000-0000-4000-8000-000000000001', 'oracle', 'todo', 0, 'To do', 'resting', NULL, '["doing"]', false, NULL),
 ('e3300000-0000-4000-8000-000000000022', 'local', 'e3300000-0000-4000-8000-000000000001', 'oracle', 'doing', 1, 'Doing', 'working', NULL, '["done"]', false, NULL),
 ('e3300000-0000-4000-8000-000000000023', 'local', 'e3300000-0000-4000-8000-000000000001', 'oracle', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
 ('e3300000-0000-4000-8000-000000000024', 'local', 'e3300000-0000-4000-8000-000000000001', 'trust-oracle', 'todo', 0, 'To do', 'resting', NULL, '["done"]', false, NULL),
 ('e3300000-0000-4000-8000-000000000025', 'local', 'e3300000-0000-4000-8000-000000000001', 'trust-oracle', 'done', 1, 'Done', 'terminal', NULL, '[]', false, NULL);
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES
 ('e3310000-0000-4000-8000-000000000001', 'local', 'e3300000-0000-4000-8000-000000000001', 'Synthetic multi-stage', '2026-02-01T00:00:01Z', '2026-02-01T00:00:01Z'),
 ('e3310000-0000-4000-8000-000000000002', 'local', 'e3300000-0000-4000-8000-000000000001', 'Synthetic todo newer', '2026-02-01T00:00:02Z', '2026-02-01T00:00:02Z'),
 ('e3310000-0000-4000-8000-000000000003', 'local', 'e3300000-0000-4000-8000-000000000001', 'Synthetic doing only', '2026-02-01T00:00:03Z', '2026-02-01T00:00:03Z'),
 ('e3310000-0000-4000-8000-000000000004', 'local', 'e3300000-0000-4000-8000-000000000001', 'Synthetic done only', '2026-02-01T00:00:04Z', '2026-02-01T00:00:04Z'),
 ('e3310000-0000-4000-8000-000000000005', 'local', 'e3300000-0000-4000-8000-000000000001', 'Synthetic related outside board', '2026-02-01T00:00:05Z', '2026-02-01T00:00:05Z'),
 ('e3310000-0000-4000-8000-000000000006', 'local', 'e3300000-0000-4000-8000-000000000001', 'Synthetic trusted github', '2026-02-01T00:00:06Z', '2026-02-01T00:00:06Z'),
 ('e3310000-0000-4000-8000-000000000007', 'local', 'e3300000-0000-4000-8000-000000000001', 'Synthetic unstamped github', '2026-02-01T00:00:07Z', '2026-02-01T00:00:07Z'),
 ('e3310000-0000-4000-8000-000000000008', 'local', 'e3300000-0000-4000-8000-000000000001', 'Synthetic untrusted github', '2026-02-01T00:00:08Z', '2026-02-01T00:00:08Z');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at, parent_board_item_id)
VALUES
 ('e3320000-0000-4000-8000-000000000001', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3310000-0000-4000-8000-000000000001', 'oracle', '["todo","doing"]',
  '[{"stage":"todo","enteredAt":"2026-02-02T00:00:00.000Z","by":"local"},{"stage":"doing","enteredAt":"2026-02-02T00:00:01.000Z","by":"local"}]', '{}', 'local', '2026-02-01T00:00:01Z', '2026-02-02T00:00:01Z', NULL),
 ('e3320000-0000-4000-8000-000000000002', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3310000-0000-4000-8000-000000000002', 'oracle', '["todo"]',
  '[{"stage":"todo","enteredAt":"2026-02-02T00:00:02.000Z","by":"other-user"}]', '{}', 'local', '2026-02-01T00:00:02Z', '2026-02-02T00:00:02Z', NULL),
 ('e3320000-0000-4000-8000-000000000003', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3310000-0000-4000-8000-000000000003', 'oracle', '["doing"]',
  '[{"stage":"doing","enteredAt":"2026-02-02T00:00:03.000Z","by":"local"}]', '{}', 'local', '2026-02-01T00:00:03Z', '2026-02-02T00:00:03Z', NULL),
 ('e3320000-0000-4000-8000-000000000004', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3310000-0000-4000-8000-000000000004', 'oracle', '["done"]',
  '[{"stage":"done","enteredAt":"2026-02-02T00:00:04.000Z","by":"oracle-user"}]', '{}', 'local', '2026-02-01T00:00:04Z', '2026-02-02T00:00:04Z', NULL),
 ('e3320000-0000-4000-8000-000000000005', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3310000-0000-4000-8000-000000000005', 'work', '[]',
  '[]', '{}', 'local', '2026-02-01T00:00:05Z', '2026-02-01T00:00:05Z', 'e3320000-0000-4000-8000-000000000002'),
 ('e3320000-0000-4000-8000-000000000006', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3310000-0000-4000-8000-000000000006', 'trust-oracle', '["todo"]',
  '[{"stage":"todo","enteredAt":"2026-02-02T00:00:06.000Z","by":"local"}]', '{}', 'local', '2026-02-01T00:00:06Z', '2026-02-02T00:00:06Z', NULL),
 ('e3320000-0000-4000-8000-000000000007', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3310000-0000-4000-8000-000000000007', 'trust-oracle', '["todo"]',
  '[{"stage":"todo","enteredAt":"2026-02-02T00:00:07.000Z","by":"local"}]', '{}', 'local', '2026-02-01T00:00:07Z', '2026-02-02T00:00:07Z', NULL),
 ('e3320000-0000-4000-8000-000000000008', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3310000-0000-4000-8000-000000000008', 'trust-oracle', '["todo"]',
  '[{"stage":"todo","enteredAt":"2026-02-02T00:00:08.000Z","by":"local"}]', '{}', 'local', '2026-02-01T00:00:08Z', '2026-02-02T00:00:08Z', NULL);
INSERT INTO factory_work_item_sources (
    id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
    external_id, source_key, key, url, labels, metadata, role, created_at, updated_at
)
VALUES (
    'e3330000-0000-4000-8000-000000000001', 'local', 'e3300000-0000-4000-8000-000000000001',
    'e3310000-0000-4000-8000-000000000005', 'github', 'github', 'pull-request',
    'pull-request:fixture/board#42', 'fixture/board#42', 'fixture/board#42',
    'https://github.com/fixture/board/pull/42', '[]',
    '{"closesWorkItemIds":["e3320000-0000-4000-8000-000000000002","e3320000-0000-4000-8000-000000000002","e3320000-0000-4000-8000-000000000005","missing"]}',
    'attached', '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z'
);
INSERT INTO factory_work_item_sources (
    id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
    external_id, source_key, key, url, labels, metadata, role, created_at, updated_at
)
VALUES
 ('e3330000-0000-4000-8000-000000000002', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3310000-0000-4000-8000-000000000001', 'github', 'github', 'issue',
  'issue:fixture/board#1', 'fixture/board#1', 'fixture/board#1',
  'https://github.com/fixture/board/issues/1', '["Bug","Urgent"]', '{}',
  'attached', '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z');
INSERT INTO factory_work_item_sources (
    id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
    external_id, source_key, key, url, labels, metadata, role, created_at, updated_at
)
VALUES
 ('e3330000-0000-4000-8000-000000000003', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3310000-0000-4000-8000-000000000001', 'linear', 'linear', 'issue',
  'issue:team/linear-1', 'team/linear-1', 'TEAM-1',
  'https://linear.app/team/issue/TEAM-1', '["Bug","Urgent","Linear"]',
  '{"linearProjectId":"linear-project-alpha","project":"delivery-context-alpha"}',
  'origin', '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z'),
 ('e3330000-0000-4000-8000-000000000004', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3310000-0000-4000-8000-000000000003', 'github', 'github', 'issue',
  'issue:fixture/board#3', 'fixture/board#3', 'fixture/board#3',
  'https://github.com/fixture/board/issues/3', '[]', '{}',
  'origin', '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z'),
 ('e3330000-0000-4000-8000-000000000005', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3310000-0000-4000-8000-000000000004', 'incidentio', 'incidentio', 'issue',
  'issue:incidentio/incident-1', 'incident-1', 'INC-1',
  'https://app.incident.io/incidents/incident-1', '[]',
  '{"incidentioIncidentId":"incident-1"}',
  'origin', '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z');
INSERT INTO factory_work_item_sources (
    id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
    external_id, source_key, key, url, labels, metadata, role, created_at, updated_at
)
VALUES
 ('e3330000-0000-4000-8000-000000000006', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3310000-0000-4000-8000-000000000006', 'github', 'github', 'issue',
  'issue:fixture/board#6', 'fixture/board#6', 'fixture/board#6',
  'https://github.com/fixture/board/issues/6', '[]', '{"authorTrusted":true}',
  'origin', '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z'),
 ('e3330000-0000-4000-8000-000000000007', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3310000-0000-4000-8000-000000000007', 'github', 'github', 'issue',
  'issue:fixture/board#7', 'fixture/board#7', 'fixture/board#7',
  'https://github.com/fixture/board/issues/7', '[]', '{}',
  'origin', '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z'),
 ('e3330000-0000-4000-8000-000000000009', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3310000-0000-4000-8000-000000000008', 'github', 'github', 'issue',
  'issue:fixture/board#8', 'fixture/board#8', 'fixture/board#8',
  'https://github.com/fixture/board/issues/8', '[]', '{"authorTrusted":false}',
  'origin', '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z');
INSERT INTO factory_work_item_sources (
    id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
    external_id, source_key, key, url, labels, metadata, role, created_at, updated_at
)
VALUES (
    'e3330000-0000-4000-8000-000000000008', 'local', 'e3300000-0000-4000-8000-000000000001',
    'e3310000-0000-4000-8000-000000000007', 'github', 'github', 'pull-request',
    'pull-request:fixture/board#7', 'fixture/board#7', 'fixture/board#7',
    'https://github.com/fixture/board/pull/7', '[]',
    '{"closesWorkItemIds":["e3320000-0000-4000-8000-000000000007"]}',
    'attached', '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z'
);
UPDATE factory_board_items SET metadata = '{"labels":["Bug","café"]}'
WHERE id = 'e3320000-0000-4000-8000-000000000002';
-- Isolated people-filter cards keep every pre-existing oracle result unchanged.
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('e3300000-0000-4000-8000-000000000013', 'local', 'e3300000-0000-4000-8000-000000000001', 'people-oracle', 'People oracle fixture', 2, 1,
        'local', '2026-02-01T00:00:00Z', 'local', '2026-02-01T00:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES
 ('e3300000-0000-4000-8000-000000000026', 'local', 'e3300000-0000-4000-8000-000000000001', 'people-oracle', 'todo', 0, 'To do', 'resting', NULL, '["doing"]', false, NULL),
 ('e3300000-0000-4000-8000-000000000027', 'local', 'e3300000-0000-4000-8000-000000000001', 'people-oracle', 'doing', 1, 'Doing', 'working', NULL, '[]', false, NULL);
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES
 ('e3340000-0000-4000-8000-000000000001', 'local', 'e3300000-0000-4000-8000-000000000001', 'People primary GitHub PR', '2026-02-03T00:00:01Z', '2026-02-03T00:00:01Z'),
 ('e3340000-0000-4000-8000-000000000002', 'local', 'e3300000-0000-4000-8000-000000000001', 'People GitHub issue', '2026-02-03T00:00:02Z', '2026-02-03T00:00:02Z'),
 ('e3340000-0000-4000-8000-000000000003', 'local', 'e3300000-0000-4000-8000-000000000001', 'People Linear item', '2026-02-03T00:00:03Z', '2026-02-03T00:00:03Z'),
 ('e3340000-0000-4000-8000-000000000004', 'local', 'e3300000-0000-4000-8000-000000000001', 'People manual item', '2026-02-03T00:00:04Z', '2026-02-03T00:00:04Z');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, metadata, created_by, created_at, updated_at, parent_board_item_id)
VALUES
 ('e3350000-0000-4000-8000-000000000001', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3340000-0000-4000-8000-000000000001', 'people-oracle', '["todo"]',
  '[{"stage":"todo","enteredAt":"2026-02-03T00:00:01.000Z","by":"factory","exitedAt":"2026-02-03T00:01:00.000Z","exitedBy":"Eve"}]',
  '{"build":{"startedBy":"Frank"},"automation":{"startedBy":"agent:worker"}}', '{"labels":["People"]}', 'factory', '2026-02-03T00:00:01Z', '2026-02-03T00:00:01Z', NULL),
 ('e3350000-0000-4000-8000-000000000002', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3340000-0000-4000-8000-000000000002', 'people-oracle', '["todo"]',
  '[{"stage":"todo","enteredAt":"2026-02-03T00:00:02.000Z","by":"system","exitedBy":"github:bot"}]',
  '{"build":{"startedBy":"automation"}}', '{}', 'factory-rule-dispatcher', '2026-02-03T00:00:02Z', '2026-02-03T00:00:02Z', NULL),
 ('e3350000-0000-4000-8000-000000000003', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3340000-0000-4000-8000-000000000003', 'people-oracle', '["doing"]',
  '[{"stage":"doing","enteredAt":"2026-02-03T00:00:03.000Z","by":"factory-project:bot"}]',
  '{}', '{}', 'factory', '2026-02-03T00:00:03Z', '2026-02-03T00:00:03Z', NULL),
 ('e3350000-0000-4000-8000-000000000004', 'local', 'e3300000-0000-4000-8000-000000000001', 'e3340000-0000-4000-8000-000000000004', 'people-oracle', '["todo"]',
  '[{"stage":"todo","enteredAt":"2026-02-03T00:00:04.000Z","by":"StageUser","exitedBy":"ExitUser"}]',
  '{"build":{"startedBy":"SessionUser"}}', '{}', 'LocalUser', '2026-02-03T00:00:04Z', '2026-02-03T00:00:04Z', NULL);
INSERT INTO factory_work_item_sources (
    id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
    external_id, source_key, key, url, labels, author, metadata, role, created_at, updated_at
)
VALUES
 ('e3360000-0000-4000-8000-000000000001', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3340000-0000-4000-8000-000000000001', 'github', 'github', 'pull-request',
  'pull-request:fixture/people#1', 'fixture/people#1', 'fixture/people#1',
  'https://github.com/fixture/people/pull/1', '["People"]', ' Alice ',
  '{"assignees":[" Bob ","Casey"],"requestedReviewers":["Dana"],"authorTrusted":true,"state":"open","draft":false}',
  'origin', '2026-02-03T00:00:00Z', '2026-02-03T00:00:00Z'),
 ('e3360000-0000-4000-8000-000000000002', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3340000-0000-4000-8000-000000000002', 'github', 'github', 'issue',
  'issue:fixture/people#2', 'fixture/people#2', 'fixture/people#2',
  'https://github.com/fixture/people/issues/2', '[]', 'ALICE',
  '{"assignee":"Bob","requestedReviewers":["IssueReviewer"]}',
  'origin', '2026-02-03T00:00:00Z', '2026-02-03T00:00:00Z'),
 ('e3360000-0000-4000-8000-000000000003', 'local', 'e3300000-0000-4000-8000-000000000001',
  'e3340000-0000-4000-8000-000000000003', 'linear', 'linear', 'issue',
  'issue:team/people-1', 'team/people-1', 'PEOPLE-1',
  'https://linear.app/team/issue/PEOPLE-1', '[]', 'Ignored Author',
  '{"creator":"Lin Creator","linearCreator":"Ignored Creator","assignee":"Lin Assignee","linearAssignee":"Ignored Assignee"}',
  'origin', '2026-02-03T00:00:00Z', '2026-02-03T00:00:00Z');
INSERT INTO factory_work_item_sources (
    id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
    external_id, source_key, key, url, labels, metadata, role, created_at, updated_at
)
VALUES (
    'e3360000-0000-4000-8000-000000000004', 'local', 'e3300000-0000-4000-8000-000000000001',
    'e3340000-0000-4000-8000-000000000002', 'github', 'github', 'pull-request',
    'pull-request:fixture/people#attached', 'fixture/people#attached', 'fixture/people#attached',
    'https://github.com/fixture/people/pull/attached', '[]',
    '{"requestedReviewers":["Ghost"]}', 'attached', '2026-02-03T00:00:00Z', '2026-02-03T00:00:00Z'
);
COMMIT;
SQL
}
