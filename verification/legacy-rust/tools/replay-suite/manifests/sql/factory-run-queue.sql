BEGIN;
DROP TRIGGER IF EXISTS parity_hold_run_queue ON factory_deferred_decisions;
DROP FUNCTION IF EXISTS parity_hold_run_queue();
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-run-queue-%';
DELETE FROM factory_board_items WHERE id IN (
    '72000000-0000-4000-8000-000000000123',
    '72000000-0000-4000-8000-000000000321',
    '72000000-0000-4000-8000-000000000111'
);
COMMIT;
