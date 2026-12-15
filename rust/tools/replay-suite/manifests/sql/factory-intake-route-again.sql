DELETE FROM audit_events WHERE factory_project_id LIKE 'e3100000-%'
    AND action = 'factory.intake.routed_again';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'intake-route-again:e3180001-%';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (
    SELECT id::text FROM factory_rule_ingress WHERE identity LIKE 'intake-route-again:e3180001-%');
DELETE FROM factory_rule_ingress WHERE identity LIKE 'intake-route-again:e3180001-%';
DELETE FROM factory_board_versions WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_intake_decisions WHERE id::text LIKE 'e3180001-%';

SELECT jsonb_build_object(
    'decisions', (SELECT coalesce(jsonb_agg(to_jsonb(d) ORDER BY d.id), '[]')
        FROM factory_intake_decisions d WHERE d.id::text LIKE 'e3180001-%'),
    'cards', (SELECT coalesce(jsonb_agg(to_jsonb(b) ORDER BY b.id), '[]')
        FROM factory_board_items b WHERE b.factory_project_id LIKE 'e3100000-%'),
    'workItems', (SELECT coalesce(jsonb_agg(to_jsonb(w) ORDER BY w.id), '[]')
        FROM factory_work_items w WHERE w.factory_project_id LIKE 'e3100000-%'),
    'ingress', (SELECT coalesce(jsonb_agg(to_jsonb(i) ORDER BY i.id), '[]')
        FROM factory_rule_ingress i WHERE i.factory_project_id LIKE 'e3100000-%'),
    'evaluations', (SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY e.id), '[]')
        FROM factory_rule_evaluations e JOIN factory_rule_ingress i ON e.ingress_id = i.id::text
        WHERE i.factory_project_id LIKE 'e3100000-%'),
    'boardVersions', (SELECT coalesce(jsonb_agg(to_jsonb(v) ORDER BY v.id), '[]')
        FROM factory_board_versions v WHERE v.factory_project_id LIKE 'e3100000-%'),
    'audit', (SELECT coalesce(jsonb_agg(to_jsonb(a) ORDER BY a.id), '[]')
        FROM audit_events a WHERE a.factory_project_id LIKE 'e3100000-%'),
    'receipts', (SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY r.id), '[]')
        FROM factory_attention_receipts r WHERE r.source_id LIKE 'e3180001-%'),
    'deferred', (SELECT coalesce(jsonb_agg(to_jsonb(d) ORDER BY d.id), '[]')
        FROM factory_deferred_decisions d WHERE d.factory_project_id LIKE 'e3100000-%')
);
