# Verbatim SQL from factory-intake-route-list-fixtures.sql. Usage: . sql/factory-intake-route-list-fixtures.sh; factory_intake_route_list_fixtures_sql | psql ...
factory_intake_route_list_fixtures_sql() {
  cat <<'SQL'
-- Apply after factory-intake-order-fixtures.sql in the isolated lab only.
INSERT INTO factory_intake_routes (id, org_id, factory_project_id, name, enabled, position,
    when_condition, board_key, phase_key, on_events, join_closed_issue, opened_files_pull_requests,
    outsider_pull_requests_gated, move_to_board_key, revision, created_by, created_at, updated_by, updated_at)
SELECT ('e3130000-0000-4000-8000-' || lpad(position::text, 12, '0'))::uuid,
    'local', 'e3100000-0000-4000-8000-' || lpad(project::text, 12, '0'), name, enabled, position,
    predicate::jsonb, owner, phase, events::jsonb, joins, files_pr,
    true, destination, 1, 'local', '2026-01-01', 'local', '2026-01-01'
FROM (VALUES
    (2, 'Later move to terminal', true, 10, NULL, 'work', 'done', '["pull_request.merged"]', false, true, 'review'),
    (2, 'Later move to unknown board', true, 11, NULL, 'work', 'done', '["pull_request.merged"]', false, true, 'gone'),
    (2, 'Later move to unknown phase', true, 12, NULL, 'work', 'landing', '["pull_request.merged"]', false, true, 'review'),
    (2, 'Cannot move an arrival between boards', true, 13, NULL, 'work', 'done', '["work_item.opened"]', false, true, 'gone'),
    (2, 'Cannot join on update', false, 14, NULL, 'review', 'review', '["pull_request.updated"]', true, false, NULL),
    (2, 'Cannot join to terminal', false, 15, NULL, 'review', 'done', '["pull_request.opened"]', true, false, NULL),
    (2, 'Owner check precedes other problems', true, 16, NULL, 'gone', 'done', '["work_item.opened"]', false, true, 'review'),
    (4, 'Filtered custom rule', true, 17, '{"operator":"OR","conditions":[{"operator":"AND","conditions":[{"field":"author.trusted","operator":"equals","value":true}]}]}',
        'custom', 'landing', NULL, false, true, NULL),
    (4, 'Malformed rule on another board', false, 18, '{"operator":"AND"}', 'work', 'landing', NULL, false, true, NULL)
) AS cases(project, name, enabled, position, predicate, owner, phase, events, joins, files_pr, destination);
SQL
}
