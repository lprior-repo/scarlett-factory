CREATE FUNCTION parity_hold_stored_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'stored board fixture blocks dispatch'; END $$;
CREATE TRIGGER parity_hold_stored_claim BEFORE UPDATE ON factory_deferred_decisions
    FOR EACH ROW WHEN (OLD.idempotency_key LIKE 'parity-stored-board-decisions-%'
        AND (NEW.status='leased' OR (OLD.status='retry' AND NEW.status='proposed')))
    EXECUTE FUNCTION parity_hold_stored_claim();
