SELECT 'board', to_jsonb(b) - 'id' - 'created_at' - 'updated_at' FROM factory_boards b WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id, board_key;
SELECT 'phase', to_jsonb(b) - 'id' FROM factory_board_phases b WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id, board_key, position, phase_key;
-- seeded_boards is a membership marker populated from an unordered board scan.
SELECT 'version', (to_jsonb(b) - 'id' - 'updated_at' - 'version') ||
    jsonb_build_object('seeded_boards', CASE WHEN b.seeded_boards IS NOT NULL THEN
        (SELECT COALESCE(jsonb_agg(key ORDER BY key COLLATE "C"), '[]'::jsonb)
         FROM jsonb_array_elements_text(b.seeded_boards) AS keys(key))
    END)
FROM factory_board_definition_versions b
WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id;
SELECT 'order', to_jsonb(b) - 'id' - 'locked_at' FROM factory_intake_route_locks b WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id;
SELECT 'route', to_jsonb(b) - 'id' - 'created_at' - 'updated_at' FROM factory_intake_routes b WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id, position, name;

BEGIN;
DELETE FROM factory_work_item_sources WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_board_items WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_work_items WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_intake_routes WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_intake_route_locks WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_board_phases WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_boards WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_board_definition_versions WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_projects WHERE id = 'e3100000-0000-4000-8000-000000000009';
COMMIT;

BEGIN;
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('e3100000-0000-4000-8000-000000000009', 'local', 'local', 'Ordered phase catalog', '2026-01-01', '2026-01-01');
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES (gen_random_uuid(), 'local', 'e3100000-0000-4000-8000-000000000009', 'custom', 'Phase catalog', 0, 1, 'local', '2026-01-01', 'local', '2026-01-01');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, exit_tool, tools, outcomes)
SELECT gen_random_uuid(), 'local', 'e3100000-0000-4000-8000-000000000009', 'custom', k, p, n, kind,
       runner::jsonb, moves::jsonb, false, exit_tool::jsonb, tools::jsonb, outcomes::jsonb
FROM (VALUES
    ('open', 0, 'Open', 'resting', NULL, '["doing"]', NULL, NULL, NULL),
    ('10', 1, 'Accepted', 'terminal', NULL, '[]', NULL, NULL, NULL),
    ('2', 2, 'Closed', 'terminal', NULL, '[]', NULL, NULL, NULL),
    ('doing', 3, 'Doing', 'working', '{}', '["10","2","10"]', '{"id":"submit_plan"}', '[]', '[]'),
    ('review', 4, 'Review', 'working', '{"skill":"factory-review","context":"work"}', '["2"]', NULL, NULL, NULL)
) v(k,p,n,kind,runner,moves,exit_tool,tools,outcomes);
COMMIT;
