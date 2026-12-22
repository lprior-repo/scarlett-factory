UPDATE factory_intake_routes SET id = ('e3170000-0000-4000-8000-' || right(factory_project_id,1) || lpad(position::text,11,'0'))::uuid,
    updated_by='fixture' WHERE factory_project_id LIKE 'e3100000-%';
INSERT INTO factory_intake_routes (id, org_id, factory_project_id, name, enabled, position, board_key,
    revision, created_by, updated_by, created_at, updated_at)
SELECT ('e3170000-0000-4000-8000-4' || lpad(n::text,11,'0'))::uuid, 'local', '$capped', 'Cap fixture ' || n,
    false, n, 'custom', 1, 'fixture', 'fixture', '2026-01-01', '2026-01-01'
FROM generate_series(1,99) n;
UPDATE factory_intake_route_locks SET intake_order = '["alpha","work","new","zebra"]', intake_order_origin = NULL
WHERE factory_project_id = '$project' AND org_id = 'local';

UPDATE factory_intake_routes SET position = (position + 1) * 10,
   when_condition = CASE name WHEN 'Work issue fallback' THEN '{"operator":"AND","conditions":[{"field":"source.kind","operator":"equals","value":"issue"}]}'::jsonb
    WHEN 'Work PR fallback' THEN '{"operator":"AND","conditions":[{"field":"source.kind","operator":"equals","value":"pull_request"}]}'::jsonb ELSE when_condition END
WHERE org_id='local' AND factory_project_id='$project';
UPDATE factory_intake_route_locks SET intake_order = '["alpha","work","new","zebra"]',intake_order_origin='explicit'
WHERE org_id='local' AND factory_project_id='$project';
