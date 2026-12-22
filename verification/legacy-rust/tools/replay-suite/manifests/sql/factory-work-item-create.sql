WITH cards AS (
    SELECT b.id::text AS card_id, b.work_item_id, (b.metadata::jsonb->>'cardNumber')::int AS number,
        to_jsonb(b) - ARRAY['created_at','updated_at','changed_at','stage_history'] AS card,
        to_jsonb(w) - ARRAY['created_at','updated_at'] AS work,
        b.created_at = w.created_at AND b.created_at = b.updated_at AND w.created_at = w.updated_at
          AND b.changed_at >= b.created_at AND (b.stage_history::jsonb->0->>'enteredAt')::timestamptz = b.created_at AS same_filing
    FROM factory_board_items b JOIN factory_work_items w ON w.id::text=b.work_item_id
    WHERE b.org_id='local' AND b.factory_project_id='$project'
), ledger AS (
    SELECT c.number, c.card_id, i.identity, i.result::jsonb - 'transitionId' AS result,
        e.id IS NOT NULL AND e.created_at=i.created_at AS evaluated,
        (SELECT count(*) FROM factory_deferred_decisions d WHERE d.evaluation_id=e.id::text) AS deferred
    FROM cards c LEFT JOIN factory_rule_ingress i ON i.org_id='local' AND i.factory_project_id='$project'
         AND i.identity='work-item:' || c.card_id || ':initial-entry'
    LEFT JOIN factory_rule_evaluations e ON e.ingress_id=i.id::text
)
SELECT jsonb_build_object(
    'cards',(SELECT jsonb_agg(to_jsonb(c) ORDER BY number) FROM cards c),
    'ledger',(SELECT jsonb_agg(to_jsonb(l) ORDER BY number) FROM ledger l),
    'sourceCount',(SELECT count(*) FROM factory_work_item_sources s WHERE s.org_id='local' AND s.factory_project_id='$project'),
    'audit',(SELECT jsonb_agg(to_jsonb(a) - ARRAY['id','occurred_at'] ORDER BY a.context::jsonb->>'userAgent') FROM audit_events a
        WHERE a.org_id='local' AND a.factory_project_id='$project' AND a.action LIKE 'factory.work_item.%')
);

SELECT jsonb_build_object(
    'cards',(SELECT jsonb_agg(to_jsonb(b) - ARRAY['created_at','updated_at','changed_at','stage_history']) FROM factory_board_items b
        WHERE b.org_id='local' AND b.factory_project_id='$project'),
    'works',(SELECT jsonb_agg(to_jsonb(w) - ARRAY['created_at','updated_at']) FROM factory_work_items w
        WHERE w.org_id='local' AND w.factory_project_id='$project'),
    'sources',(SELECT jsonb_agg(to_jsonb(s) - ARRAY['created_at','updated_at','synced_at']) FROM factory_work_item_sources s
        WHERE s.org_id='local' AND s.factory_project_id='$project'),
    'audit',(SELECT jsonb_agg(to_jsonb(a) - ARRAY['id','occurred_at'] ORDER BY a.action, a.context::jsonb->>'userAgent') FROM audit_events a
        WHERE a.org_id='local' AND a.factory_project_id='$project' AND a.action LIKE 'factory.work_item.%')
);
