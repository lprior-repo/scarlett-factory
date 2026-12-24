UPDATE factory_intake_routes SET id = ('$rule_prefix' || right(factory_project_id,1) || lpad(position::text,11,'0'))::uuid,
    position = (position + 1) * 10, updated_by='fixture'
WHERE factory_project_id LIKE 'e3100000-%';
UPDATE factory_intake_routes SET revision=7 WHERE id='$remove';
UPDATE factory_intake_route_locks SET intake_order='["alpha","work","new","zebra"]', intake_order_origin=NULL
WHERE factory_project_id='$project';
UPDATE factory_intake_route_locks SET intake_order='["review","work"]', intake_order_origin='explicit'
WHERE factory_project_id='$legacy';
