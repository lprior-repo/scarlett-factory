UPDATE factory_intake_routes SET
    id = ((CASE factory_project_id WHEN '$project' THEN 'e314' ELSE 'e315' END) || '0000-0000-4000-8000-00000000000' || (position + 1))::uuid,
    updated_by = 'fixture',
    outsider_pull_requests_gated = CASE WHEN position = 0 THEN NULL ELSE outsider_pull_requests_gated END
WHERE factory_project_id IN ('$project','$legacy') AND org_id = 'local';
UPDATE factory_intake_route_locks SET intake_order = '["alpha","work","new","zebra"]', intake_order_origin = NULL
WHERE factory_project_id = '$project' AND org_id = 'local';
UPDATE factory_intake_route_locks SET intake_order = '["work","review"]', intake_order_origin = 'explicit'
WHERE factory_project_id = '$legacy' AND org_id = 'local';
INSERT INTO factory_intake_routes (id, org_id, factory_project_id, name, enabled, position, board_key, revision, created_by, updated_by, created_at, updated_at)
SELECT ('e3160000-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid, 'local', '$legacy', 'Rule ' || n, false, n+4, 'review', 1,
       'fixture', 'fixture', '2026-01-01', '2026-01-01'
FROM generate_series(1,99) n;
