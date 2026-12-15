DROP TRIGGER IF EXISTS parity_hold_decision_dispatch ON factory_deferred_decisions;
DROP TRIGGER IF EXISTS parity_block_decision_receipt ON factory_attention_receipts;
DROP TRIGGER IF EXISTS parity_block_decision_card ON factory_board_items;
DROP FUNCTION IF EXISTS parity_hold_decision_dispatch();
DROP FUNCTION IF EXISTS parity_block_decision_receipt();
DROP FUNCTION IF EXISTS parity_block_decision_card();
DELETE FROM audit_events WHERE metadata::jsonb->>'decisionId' LIKE '78100000-0000-4000-8000-%';
DELETE FROM factory_attention_receipts WHERE source_id LIKE '78100000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-decision-action-%';
DELETE FROM factory_board_items WHERE id::text LIKE '78200000-0000-4000-8000-%';
DELETE FROM factory_work_items WHERE id::text LIKE '78300000-0000-4000-8000-%';

SELECT jsonb_build_object(
 'decisions',(SELECT jsonb_agg(CASE WHEN :'mode' = 'normalized' AND d.status IN ('pending','retry')
     THEN to_jsonb(d)-'updated_at'-'available_at'-'approved_at' ELSE to_jsonb(d) END ORDER BY d.id)
     FROM factory_deferred_decisions d WHERE idempotency_key LIKE 'parity-decision-action-%'),
 'receipts',(SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id)
     FROM factory_attention_receipts r WHERE source_id LIKE '78100000-0000-4000-8000-%'),
 'cards',(SELECT jsonb_agg(CASE WHEN :'mode' = 'normalized' THEN to_jsonb(b)-'autonomy_armed_at'
     ELSE to_jsonb(b) END ORDER BY b.id) FROM factory_board_items b WHERE id::text LIKE '78200000-0000-4000-8000-%'),
 'audit',(SELECT jsonb_agg(CASE WHEN :'mode' = 'normalized' THEN to_jsonb(a)-'id'-'occurred_at'
     ELSE to_jsonb(a) END ORDER BY a.metadata::jsonb->>'decisionId')
     FROM audit_events a WHERE a.metadata::jsonb->>'decisionId' LIKE '78100000-0000-4000-8000-%'));

CREATE FUNCTION parity_block_decision_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'decision action receipt fault'; END $$;
CREATE TRIGGER parity_block_decision_receipt BEFORE DELETE ON factory_attention_receipts
 FOR EACH ROW WHEN (OLD.source_id='78100000-0000-4000-8000-000000000006') EXECUTE FUNCTION parity_block_decision_receipt();

CREATE FUNCTION parity_block_decision_card() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'decision action card fault'; END $$;
CREATE TRIGGER parity_block_decision_card BEFORE UPDATE ON factory_board_items
 FOR EACH ROW WHEN (OLD.id='78200000-0000-4000-8000-000000000004') EXECUTE FUNCTION parity_block_decision_card();
