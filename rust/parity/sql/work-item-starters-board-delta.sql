-- Board rows seeded for one project scope, with generated ids and timestamps left out.
\set ON_ERROR_STOP on
SELECT 'board', board_key, name, description, position, revision, created_by, updated_by
  FROM factory_boards WHERE factory_project_id = :'scope' ORDER BY board_key;
SELECT 'phase', board_key, phase_key, position, name, description, kind, runner, next_phases, auto_start,
       auto_start_when, exit_tool, tools, outcomes
  FROM factory_board_phases WHERE factory_project_id = :'scope' ORDER BY board_key, position;
SELECT 'version', seeded_boards, applied_migrations FROM factory_board_definition_versions
  WHERE factory_project_id = :'scope' ORDER BY 1;
