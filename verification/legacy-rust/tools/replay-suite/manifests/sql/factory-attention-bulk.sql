BEGIN;
DELETE FROM factory_attention_receipts AS r
USING factory_deferred_decisions AS d
WHERE r.source_id = d.id::text
  AND (d.idempotency_key LIKE 'read-all-%' OR d.idempotency_key LIKE 'parity-attention-%');
DELETE FROM factory_deferred_decisions
WHERE idempotency_key LIKE 'read-all-%' OR idempotency_key LIKE 'parity-attention-%';
COMMIT;
