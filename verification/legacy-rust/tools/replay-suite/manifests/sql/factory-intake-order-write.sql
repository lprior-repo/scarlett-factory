SELECT 'lock', to_jsonb(l) - 'id' - 'locked_at'
FROM factory_intake_route_locks l WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%'
ORDER BY factory_project_id;
SELECT 'audit', to_jsonb(a) - 'id' - 'occurred_at'
FROM audit_events a WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%'
AND action IN ('factory.intake_order.updated','factory.intake_order.evaluator_updated')
ORDER BY factory_project_id, action, metadata;
