UPDATE factory_intake_routes
SET id = ('$route_prefix' || (position + 1)::text)::uuid,
    position = 20 + CASE position WHEN 1 THEN 3 WHEN 2 THEN 1 WHEN 3 THEN 2 ELSE position END,
    updated_by = 'fixture',
    on_events = CASE WHEN position = 1 THEN '["work_item.opened"]'::jsonb ELSE on_events END
WHERE org_id = 'local' AND factory_project_id = '$project';
UPDATE factory_intake_route_locks
SET intake_order = '["alpha","work","new","zebra"]'::jsonb, intake_order_origin = NULL
WHERE org_id = 'local' AND factory_project_id = '$project';
