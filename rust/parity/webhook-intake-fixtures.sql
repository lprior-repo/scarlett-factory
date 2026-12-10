-- Disposable webhook parity only: intake-configured version of the linked project (a7000000-...-001).
-- One enabled issue route to Alpha; no other board, so the create path has a single target.
BEGIN;
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES (gen_random_uuid(), 'org_oracle', 'a7000000-0000-4000-8000-000000000001', 'alpha', 'Alpha', 0, 1, 'user_oracle', '2026-01-01', 'user_oracle', '2026-01-01')
ON CONFLICT DO NOTHING;
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
SELECT gen_random_uuid(), 'org_oracle', 'a7000000-0000-4000-8000-000000000001', 'alpha', v.key, v.pos, v.name, v.kind, NULL, v.moves::jsonb, false, NULL
FROM (VALUES ('landing', 0, 'Landing', 'resting', '["done"]'), ('done', 1, 'Done', 'terminal', '[]')) v(key,pos,name,kind,moves)
ON CONFLICT DO NOTHING;
INSERT INTO factory_intake_route_locks (id, org_id, factory_project_id, locked_at, seeded_defaults, intake_order, intake_order_origin, intake_evaluator)
VALUES (gen_random_uuid(), 'org_oracle', 'a7000000-0000-4000-8000-000000000001', '2026-01-01', '["outside-authors","outside-author-pull-requests","pull-requests","closed-completed","closed-canceled","reopened","pull-request-merged","pull-request-closed","pull-request-closed-issue","pull-request-updated","pull-request-review-requested","linked-pull-request","everything-else"]'::jsonb,
        '["alpha"]'::jsonb, 'explicit', 'intake-order')
ON CONFLICT DO NOTHING;
INSERT INTO factory_intake_routes (id, org_id, factory_project_id, name, enabled, position, when_condition, board_key, phase_key,
    on_events, join_closed_issue, opened_files_pull_requests, outsider_pull_requests_gated, revision, created_by, created_at, updated_by, updated_at)
VALUES (gen_random_uuid(), 'org_oracle', 'a7000000-0000-4000-8000-000000000001', 'Issue to Alpha', true, 0, NULL, 'alpha', NULL,
        '["work_item.opened"]'::jsonb, false, true, false, 1, 'user_oracle', '2026-01-01', 'user_oracle', '2026-01-01');
COMMIT;
