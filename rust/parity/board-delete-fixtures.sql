-- Remove only the dedicated board-delete fixtures. Keep seeded Work and the project.
BEGIN;
DELETE FROM factory_board_items
  WHERE id = '72000000-0000-4000-8000-000000000101';
DELETE FROM factory_intake_routes
  WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000001'
    AND board_key IN ('custom-empty', 'custom-occupied');
DELETE FROM factory_board_phases
  WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000001'
    AND board_key IN ('custom-empty', 'custom-occupied');
DELETE FROM factory_boards
  WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000001'
    AND board_key IN ('custom-empty', 'custom-occupied');
COMMIT;
