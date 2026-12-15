SELECT 'board_item', to_jsonb(b) FROM factory_board_items b WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'work_item', to_jsonb(w) FROM factory_work_items w WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'source', to_jsonb(s) FROM factory_work_item_sources s WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'decision', to_jsonb(d) FROM factory_intake_decisions d WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'deferred', to_jsonb(d) FROM factory_deferred_decisions d WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'ingress', to_jsonb(i) FROM factory_rule_ingress i WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;
SELECT 'route', to_jsonb(r) FROM factory_intake_routes r WHERE factory_project_id LIKE 'e3100000-%'
    AND (NOT :'allow_bootstrap'::boolean OR factory_project_id <> 'e3100000-0000-4000-8000-000000000003') ORDER BY id;
SELECT 'order', to_jsonb(l) - 'locked_at' FROM factory_intake_route_locks l WHERE factory_project_id LIKE 'e3100000-%'
    AND (NOT :'allow_bootstrap'::boolean OR factory_project_id <> 'e3100000-0000-4000-8000-000000000003') ORDER BY id;
SELECT 'audit', to_jsonb(a) FROM audit_events a WHERE factory_project_id LIKE 'e3100000-%' ORDER BY id;

SELECT 'route', to_jsonb(r) - 'id' - 'created_at' - 'updated_at' FROM factory_intake_routes r
    WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000003' ORDER BY position;
SELECT 'order', to_jsonb(l) - 'id' - 'locked_at' FROM factory_intake_route_locks l
    WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000003' ORDER BY org_id;

INSERT INTO work_items (id, org_id, factory_project_id, board, external_source, source_key, title,
    stages, stage_history, sessions, metadata, revision, created_by, created_at, updated_at)
VALUES ('e3110000-0000-4000-8000-000000000001','local','e3100000-0000-4000-8000-000000000001',
    'work','{"integrationId":"github","type":"issue","externalId":"legacy-issue","url":"https://github.com/acme/repo/issues/32"}',
    'github:issue:legacy-issue','Pending legacy issue','["landing"]','[]','{}',
    '{"labels":[{"name":"triage"}],"author":"casey","state":"open","number":32}',1,'local',
    '2026-01-01','2026-01-01');
