BEGIN;
DROP TRIGGER IF EXISTS parity_block_dismissal ON factory_attention_receipts;
DROP FUNCTION IF EXISTS parity_block_dismissal();
DELETE FROM audit_events WHERE metadata::jsonb->>'decisionId' LIKE '78000000-0000-4000-8000-%';
DELETE FROM factory_attention_receipts WHERE source_id LIKE '78000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-dismiss-%';
COMMIT;

SELECT jsonb_build_object(
    'decisions', (SELECT jsonb_agg(CASE WHEN d.status = 'dismissed' THEN
        to_jsonb(d) - 'updated_at' - 'completed_at' ELSE to_jsonb(d) END ORDER BY d.id)
        FROM factory_deferred_decisions d WHERE idempotency_key LIKE 'parity-dismiss-%'),
    'receipts', (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id)
        FROM factory_attention_receipts r WHERE source_id LIKE '78000000-0000-4000-8000-%'),
    'audit', (SELECT jsonb_agg(to_jsonb(a) - 'occurred_at' - 'id' ORDER BY a.metadata::jsonb->>'decisionId')
        FROM audit_events a WHERE a.metadata::jsonb->>'decisionId' LIKE '78000000-0000-4000-8000-%')
);

CREATE FUNCTION parity_block_dismissal() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'refuse decision receipt deletion for atomicity replay'; END $$;
CREATE TRIGGER parity_block_dismissal BEFORE DELETE ON factory_attention_receipts
  FOR EACH ROW WHEN (OLD.source_id = '78000000-0000-4000-8000-000000000006')
  EXECUTE FUNCTION parity_block_dismissal();
