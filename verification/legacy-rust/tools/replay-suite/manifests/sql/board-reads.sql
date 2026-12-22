BEGIN;
DELETE FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id IN ('a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012');
DELETE FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id IN ('a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012');
DELETE FROM factory_board_definition_versions WHERE org_id = 'local'
  AND factory_project_id IN ('a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012');
DELETE FROM factory_projects WHERE id IN ('a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012');
INSERT INTO factory_projects
SELECT (jsonb_populate_record(NULL::factory_projects,
    to_jsonb(p) || jsonb_build_object('id', ids.id, 'name', ids.name))).*
FROM factory_projects p
CROSS JOIN (VALUES ('a1000000-0000-4000-8000-000000000011', 'Unseeded Work'),
                   ('a1000000-0000-4000-8000-000000000012', 'Unseeded list')) AS ids(id, name)
WHERE p.id = 'a1000000-0000-4000-8000-000000000004';
COMMIT;

BEGIN;
DELETE FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000013';
DELETE FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000013';
DELETE FROM factory_board_definition_versions WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000013';
DELETE FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000013';
COMMIT;

INSERT INTO factory_projects
SELECT (jsonb_populate_record(NULL::factory_projects,
    to_jsonb(p) || jsonb_build_object('id', 'a1000000-0000-4000-8000-000000000013',
                                      'name', 'Missing Work target'))).*
FROM factory_projects p WHERE p.id = 'a1000000-0000-4000-8000-000000000004';

BEGIN;
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('71000000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000002',
        'Legacy Review fixture', '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                                stage_history, sessions, created_by, created_at, updated_at)
VALUES ('72000000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000002',
        '71000000-0000-4000-8000-000000000005', 'review', '["review"]', '[]', '{}', 'local',
        '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');
INSERT INTO factory_skill_overrides
    (id, org_id, factory_project_id, skill_name, content, base_hash, kind, updated_by, updated_at)
VALUES ('7a000000-0000-4000-8000-000000000008', 'local', 'a1000000-0000-4000-8000-000000000003',
        'parity-created-runner', 'Run the local parity check.', 'fixture', 'created', 'local', '2026-02-03T10:00:00Z'),
       ('7a000000-0000-4000-8000-000000000009', 'local', 'a1000000-0000-4000-8000-000000000001',
        'parity-foreign-runner', 'This skill belongs to a different project.', 'fixture', 'created', 'local', '2026-02-03T10:00:00Z');
COMMIT;

BEGIN;
DELETE FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000004' AND board_key = 'work';
DELETE FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000004' AND board_key = 'work';
UPDATE factory_board_phases SET runner = '{"context":"work","skill":"parity-foreign-runner"}'
WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000003'
  AND board_key = 'parity-custom' AND phase_key = 'check';
DELETE FROM factory_board_phases WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000003' AND board_key LIKE 'parity-bad-%';
DELETE FROM factory_boards WHERE org_id = 'local'
  AND factory_project_id = 'a1000000-0000-4000-8000-000000000003' AND board_key LIKE 'parity-bad-%';
UPDATE factory_board_phases SET next_phases = '["triage"]'::jsonb
WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000001'
  AND board_key = 'work' AND phase_key = 'intake';
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('b3300000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-empty', 'Empty fixture', 1, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-name', '', 2, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-initial', 'Working initial fixture', 3, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-context', 'Bad context fixture', 4, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent', 'Bad agent fixture', 5, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000006', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-tool', 'Bad tool fixture', 6, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000007', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model', 'Bad model fixture', 7, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000008', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model-agent', 'Bad model agent fixture', 8, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z'),
       ('b3300000-0000-4000-8000-000000000009', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent-name', 'Bad agent name fixture', 9, 1,
        'local', '2026-02-03T10:00:00Z', 'local', '2026-02-03T10:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES ('b3300000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-name', 'intake', 0, 'Intake', 'resting', NULL, '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000012', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-name', 'done', 1, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000013', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-initial', 'start', 0, 'Start', 'working', '{"context":"work"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000014', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-initial', 'done', 1, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000015', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-context', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000016', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-context', 'build', 1, 'Build', 'working', '{"context":"nope"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000017', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-context', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000021', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000022', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent', 'build', 1, 'Build', 'working', '{"agentId":7}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000023', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000031', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-tool', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000032', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-tool', 'build', 1, 'Build', 'working', '{"context":"work"}', '["done"]', false, '["factory_review_source", 7]'),
       ('b3300000-0000-4000-8000-000000000033', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-tool', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000041', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000042', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model', 'build', 1, 'Build', 'working', '{"agentId":"code-agent","model":"gpt-5"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000043', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000044', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model-agent', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000045', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model-agent', 'build', 1, 'Build', 'working', '{"agentId":"other-agent","model":"gpt-5"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000046', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-model-agent', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('b3300000-0000-4000-8000-000000000047', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent-name', 'intake', 0, 'Intake', 'resting', NULL, '["build"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000048', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent-name', 'build', 1, 'Build', 'working', '{"agentId":"Bad Agent!"}', '["done"]', false, NULL),
       ('b3300000-0000-4000-8000-000000000049', 'local', 'a1000000-0000-4000-8000-000000000003', 'parity-bad-agent-name', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL);
COMMIT;
