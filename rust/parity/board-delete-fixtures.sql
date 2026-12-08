-- Reset the replay project's definitions and intake state. Keep the Work board and project.
BEGIN;
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
  VALUES ('a5100000-0000-4000-8000-000000000001', 'local', 'local', 'Board deletion replay', now(), now())
  ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
  VALUES ('a5100000-0000-4000-8000-000000000002', 'local', 'local', 'Board deletion orphan replay', now(), now())
  ON CONFLICT (id) DO NOTHING;
DELETE FROM factory_board_items
  WHERE id = '72000000-0000-4000-8000-000000000101';
DELETE FROM factory_board_items
  WHERE id = '72000000-0000-4000-8000-000000000201';
DELETE FROM factory_intake_routes
  WHERE org_id = 'local' AND factory_project_id = 'a5100000-0000-4000-8000-000000000001'
    AND board_key IN ('work', 'custom-empty', 'custom-occupied');
DELETE FROM factory_intake_route_locks
  WHERE org_id = 'local' AND factory_project_id = 'a5100000-0000-4000-8000-000000000001';
DELETE FROM factory_board_phases
  WHERE org_id = 'local' AND factory_project_id = 'a5100000-0000-4000-8000-000000000001'
    AND board_key IN ('custom-empty', 'custom-occupied');
DELETE FROM factory_boards
  WHERE org_id = 'local' AND factory_project_id = 'a5100000-0000-4000-8000-000000000001'
    AND board_key IN ('custom-empty', 'custom-occupied');
DELETE FROM factory_board_phases
  WHERE org_id = 'local' AND factory_project_id = 'a5100000-0000-4000-8000-000000000002'
    AND board_key = 'custom-orphan';
DELETE FROM factory_boards
  WHERE org_id = 'local' AND factory_project_id = 'a5100000-0000-4000-8000-000000000002'
    AND board_key = 'custom-orphan';
COMMIT;
