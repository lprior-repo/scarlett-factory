SELECT jsonb_build_object(
 'boards',(SELECT jsonb_agg(to_jsonb(b)-ARRAY['created_at','updated_at','changed_at'] ORDER BY w.title)
     FROM factory_board_items b JOIN factory_work_items w ON w.id::text=b.work_item_id
     WHERE b.org_id='local' AND b.factory_project_id='$project'),
 'work',(SELECT jsonb_agg(to_jsonb(w)-ARRAY['created_at','updated_at'] ORDER BY title)
     FROM factory_work_items w WHERE org_id='local' AND factory_project_id='$project'),
 'sources',(SELECT jsonb_agg(to_jsonb(s)-ARRAY['created_at','updated_at','synced_at'] ORDER BY source_key)
     FROM factory_work_item_sources s WHERE org_id='local' AND factory_project_id='$project'),
 'ledger',(SELECT jsonb_agg(jsonb_build_object('identity',i.identity,'result',i.result-'transitionId',
     'evaluated',i.created_at=e.created_at,'decisions',(SELECT count(*) FROM factory_deferred_decisions d WHERE d.evaluation_id=e.id::text))
     ORDER BY w.title) FROM factory_rule_ingress i JOIN factory_rule_evaluations e ON e.ingress_id=i.id::text
     JOIN factory_board_items b ON b.id::text=i.result->>'itemId' JOIN factory_work_items w ON w.id::text=b.work_item_id
     WHERE i.org_id='local' AND i.factory_project_id='$project'),
 'audit',(SELECT jsonb_agg(to_jsonb(a)-ARRAY['id','occurred_at'] ORDER BY a.action,a.context->>'userAgent')
     FROM audit_events a WHERE org_id='local' AND factory_project_id='$project' AND action LIKE 'factory.work_item.%'));

INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,key,state,labels,metadata,role,revision,created_at,updated_at)
VALUES ('$attached','local','$project','$work','github','github','issue','issue:github:410:issue:52','github:issue:github:410:issue:52','https://github.com/omp-fixture/repo/issues/52','omp-fixture/repo#52','closed','[]','{"sentinel":true}','attached',7,'2026-01-02T00:00:00Z','2026-01-02T00:00:00Z');
UPDATE factory_board_items SET stages='["planning"]', stage_history='[{"stage":"planning","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',revision=5 WHERE id='$card';
