DROP TRIGGER IF EXISTS parity_reject_board_patch ON factory_board_items;
DROP FUNCTION IF EXISTS parity_reject_board_patch();

CREATE FUNCTION parity_reject_board_patch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id IN ('72000000-0000-4000-8000-000000000011', '72000000-0000-4000-8000-000000000025',
                  '72000000-0000-4000-8000-000000000081') AND NEW.metadata::jsonb @> '{"reject":true}' THEN
        RAISE EXCEPTION 'parity board write failed after split-row updates';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER parity_reject_board_patch BEFORE UPDATE ON factory_board_items
    FOR EACH ROW EXECUTE FUNCTION parity_reject_board_patch();

SELECT jsonb_build_object(
    'cards', (SELECT jsonb_agg(to_jsonb(b) ORDER BY b.id) FROM factory_board_items b WHERE b.id IN ('$manual', '$sourced')),
    'work', (SELECT jsonb_agg(to_jsonb(w) ORDER BY w.id) FROM factory_work_items w
        WHERE w.id IN ('71000000-0000-4000-8000-000000000011', '71000000-0000-4000-8000-000000000012')),
    'sources', (SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM factory_work_item_sources s
        WHERE s.id = '73000000-0000-4000-8000-000000000011'),
    'audit', (SELECT coalesce(jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY to_jsonb(a)-'id'-'occurred_at'), '[]'::jsonb)
        FROM audit_events a WHERE a.org_id = 'local' AND a.factory_project_id = '$project'
            AND a.action = 'factory.work_item.updated'
            AND (a.targets::jsonb -> 0 ->> 'id') IN ('$manual', '$sourced'))
);

SELECT jsonb_build_object('card', to_jsonb(b), 'work', to_jsonb(w),
    'sources', (SELECT coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.role = 'attached', s.created_at, s.id), '[]'::jsonb)
        FROM factory_work_item_sources s WHERE s.org_id = b.org_id AND s.factory_project_id = b.factory_project_id
        AND s.work_item_id = b.work_item_id),
    'audit', (SELECT coalesce(jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY to_jsonb(a)-'id'-'occurred_at'), '[]'::jsonb)
        FROM audit_events a WHERE a.org_id = b.org_id AND a.factory_project_id = b.factory_project_id
        AND a.action = 'factory.work_item.updated' AND a.targets::jsonb -> 0 ->> 'id' = '$1'))
FROM factory_board_items b JOIN factory_work_items w ON w.id::text = b.work_item_id
WHERE b.org_id = 'local' AND b.id = '$1';
