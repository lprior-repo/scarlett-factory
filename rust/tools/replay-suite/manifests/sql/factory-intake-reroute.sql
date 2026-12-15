DELETE FROM factory_attention_receipts WHERE id::text LIKE 'e3130004-%';
DELETE FROM factory_deferred_decisions WHERE id::text LIKE 'e3130003-%';
DELETE FROM factory_board_versions WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM audit_events WHERE factory_project_id LIKE 'e3100000-%' AND action = 'factory.intake_route.rerouted';

SELECT 'board_item', to_jsonb(b) FROM factory_board_items b WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'work_item', to_jsonb(w) FROM factory_work_items w WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'source', to_jsonb(s) FROM factory_work_item_sources s WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'audit', to_jsonb(a) FROM audit_events a WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;

SELECT 'lock', to_jsonb(l) - 'id' - 'locked_at' FROM factory_intake_route_locks l
 WHERE factory_project_id LIKE 'e3100000-%' AND org_id = 'local' ORDER BY factory_project_id;
SELECT 'rule', to_jsonb(r) - 'id' - 'created_at' - 'updated_at' FROM factory_intake_routes r
 WHERE factory_project_id LIKE 'e3100000-%' AND org_id = 'local' ORDER BY factory_project_id, position;

SELECT 'work', to_jsonb(w) FROM factory_work_items w WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'source', to_jsonb(s) FROM factory_work_item_sources s WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;

SELECT 'cards', jsonb_agg(to_jsonb(b)-'updated_at'-'changed_at' ORDER BY id) FROM factory_board_items b
 WHERE factory_project_id LIKE 'e3100000-%';
SELECT 'decisions', jsonb_agg(to_jsonb(d)-'updated_at'-'completed_at' ORDER BY id) FROM factory_deferred_decisions d
 WHERE id::text LIKE 'e3130003-%';
SELECT 'receipts', jsonb_agg(to_jsonb(r) ORDER BY id) FROM factory_attention_receipts r WHERE id::text LIKE 'e3130004-%';
SELECT 'audit', jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY occurred_at,xmin::text::bigint) FROM audit_events a
 WHERE factory_project_id LIKE 'e3100000-%' AND action = 'factory.intake_route.rerouted';

SELECT board = 'new' AND stages = '["landing"]' AND revision = 8
    AND changed_at = '2099-01-03T00:00:00.001Z' AND stage_history =
    '[{"stage":"landing","enteredAt":"2026-01-01T00:00:00.000Z","by":"fixture"}]'
FROM factory_board_items WHERE id = 'e3120000-0000-4000-8000-000000000002';
SELECT board IS NULL AND stages = '["done"]'
FROM factory_board_items WHERE id = 'e3120000-0000-4000-8000-000000000011';
SELECT count(*) = 2 AND bool_and(board = 'work' AND stages = '["landing"]'
    AND stage_history->0->>'stage' = 'intake' AND stage_history->0->>'exitedBy' = 'local'
    AND stage_history->1->>'stage' = 'landing' AND stage_history->1->>'by' = 'local'
    AND (stage_history->0->>'exitedAt')::timestamptz = updated_at
    AND (stage_history->1->>'enteredAt')::timestamptz = updated_at)
FROM factory_board_items WHERE id IN ('e3120000-0000-4000-8000-000000000204','e3120000-0000-4000-8000-000000000205');
SELECT status = 'superseded' AND completed_at = updated_at AND updated_at > '2026-01-03'
FROM factory_deferred_decisions WHERE id = 'e3130003-0000-4000-8000-000000000001';
SELECT status = 'superseded' AND completed_at = '2026-01-04' AND updated_at > '2026-01-03'
FROM factory_deferred_decisions WHERE id = 'e3130003-0000-4000-8000-000000000002';
SELECT string_agg(status,',' ORDER BY id) = 'queued,proposed,proposed,proposed'
FROM factory_deferred_decisions WHERE id::text BETWEEN 'e3130003-0000-4000-8000-000000000003' AND 'e3130003-0000-4000-8000-000000000006';
SELECT string_agg(right(id::text,1),'' ORDER BY id) = '346789' FROM factory_attention_receipts WHERE id::text LIKE 'e3130004-%';
SELECT string_agg((version <> 'before')::int::text,'' ORDER BY factory_project_id) = '1110'
FROM factory_board_versions WHERE id::text LIKE 'e3130002-%';
