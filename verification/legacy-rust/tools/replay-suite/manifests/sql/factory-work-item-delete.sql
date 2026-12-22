DROP TRIGGER IF EXISTS parity_reject_child_detach ON factory_board_items;
DROP FUNCTION IF EXISTS parity_reject_child_detach();

SELECT jsonb_build_object(
 'cards', (SELECT jsonb_agg(to_jsonb(t) - 'changed_at' - 'updated_at' ORDER BY id) FROM factory_board_items t WHERE id::text LIKE 'd6000000-%'),
 'work', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_work_items t WHERE id::text LIKE 'd5000000-%'),
 'tombstones', (SELECT jsonb_agg(to_jsonb(t) - 'deleted_at' ORDER BY id) FROM factory_board_item_tombstones t WHERE id::text LIKE 'd6000000-%'),
 'locks', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_work_item_split_locks t WHERE id::text LIKE 'd6000000-%'),
 'follows', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_work_item_subscriptions t WHERE id::text LIKE 'd7f00000-%'),
 'sources', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_work_item_sources t WHERE id::text LIKE 'd7f00000-%'),
 'ingress', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_rule_ingress t WHERE id::text LIKE 'd8f00000-%'),
 'evaluations', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_rule_evaluations t WHERE id::text LIKE 'd8f00000-%'),
 'decisions', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_deferred_decisions t WHERE id::text LIKE 'd8f00000-%'),
 'receipts', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM factory_attention_receipts t WHERE id::text LIKE 'd9f00000-%'),
 'audit', (SELECT jsonb_agg(to_jsonb(t) - 'id' - 'occurred_at' ORDER BY targets->0->>'id') FROM audit_events t WHERE action='factory.work_item.deleted' AND targets->0->>'id' LIKE 'd6000000-%')
);

CREATE FUNCTION parity_reject_child_detach() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id = 'd6000000-0000-4000-8000-000000000012' THEN
        RAISE EXCEPTION 'fixture forced child detach failure';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER parity_reject_child_detach BEFORE UPDATE ON factory_board_items
  FOR EACH ROW EXECUTE FUNCTION parity_reject_child_detach();
