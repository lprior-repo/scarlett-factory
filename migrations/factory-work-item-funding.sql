CREATE TABLE IF NOT EXISTS factory_work_item_funding (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    limit_microusd bigint NOT NULL,
    reserved_microusd bigint NOT NULL DEFAULT 0,
    spent_microusd bigint NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, factory_project_id, work_item_id),
    CONSTRAINT factory_work_item_funding_amounts_check CHECK (
        limit_microusd >= 0 AND reserved_microusd >= 0 AND spent_microusd >= 0
        AND reserved_microusd <= limit_microusd
        AND spent_microusd <= limit_microusd - reserved_microusd
    )
);

CREATE TABLE IF NOT EXISTS factory_work_item_funding_reservations (
    pending_start_id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    parent text,
    lease_owner text NOT NULL,
    claim_generation bigint NOT NULL,
    granted_microusd bigint NOT NULL,
    remaining_microusd bigint NOT NULL,
    next_call_number bigint NOT NULL DEFAULT 1,
    status text NOT NULL DEFAULT 'reserved',
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (pending_start_id, work_item_generation, attempt_ordinal),
    CONSTRAINT factory_work_item_funding_reservation_amounts_check CHECK (
        granted_microusd > 0 AND remaining_microusd >= 0 AND remaining_microusd <= granted_microusd
    ),
    CONSTRAINT factory_work_item_funding_reservation_status_check CHECK (status IN ('reserved', 'released'))
);

CREATE TABLE IF NOT EXISTS factory_work_item_funding_tickets (
    ticket_id uuid PRIMARY KEY,
    pending_start_id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    parent text,
    lease_owner text NOT NULL,
    claim_generation bigint NOT NULL,
    call_number bigint NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    scope text NOT NULL,
    reserved_microusd bigint NOT NULL,
    actual_microusd bigint,
    status text NOT NULL DEFAULT 'held',
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT factory_work_item_funding_tickets_attempt_call_unique UNIQUE
        (pending_start_id, work_item_generation, attempt_ordinal, call_number),
    CONSTRAINT factory_work_item_funding_ticket_amounts_check CHECK (
        reserved_microusd > 0 AND (actual_microusd IS NULL OR
        actual_microusd BETWEEN 0 AND reserved_microusd)
    ),
    CONSTRAINT factory_work_item_funding_ticket_status_check CHECK (
        (status IN ('held', 'unknown') AND actual_microusd IS NULL)
        OR (status = 'settled' AND actual_microusd IS NOT NULL)
    ),
    CONSTRAINT factory_work_item_funding_ticket_reservation_fk FOREIGN KEY
        (pending_start_id, work_item_generation, attempt_ordinal)
        REFERENCES factory_work_item_funding_reservations
        (pending_start_id, work_item_generation, attempt_ordinal)
);

CREATE INDEX IF NOT EXISTS factory_work_item_funding_tickets_unsettled_idx
    ON factory_work_item_funding_tickets (status, created_at)
    WHERE status IN ('held', 'unknown');

ALTER TABLE factory_work_item_funding_reservations
    ADD COLUMN IF NOT EXISTS next_call_number bigint NOT NULL DEFAULT 1;

UPDATE factory_work_item_funding_reservations AS r
SET next_call_number = calls.next_call_number
FROM (
    SELECT pending_start_id, work_item_generation, attempt_ordinal, MAX(call_number) + 1 AS next_call_number
    FROM factory_work_item_funding_tickets
    GROUP BY pending_start_id, work_item_generation, attempt_ordinal
) AS calls
WHERE r.pending_start_id = calls.pending_start_id
  AND r.work_item_generation = calls.work_item_generation
  AND r.attempt_ordinal = calls.attempt_ordinal
  AND r.next_call_number < calls.next_call_number;

ALTER TABLE factory_work_item_funding_tickets
    ADD COLUMN IF NOT EXISTS unknown_reason text,
    ADD COLUMN IF NOT EXISTS settled_reason text,
    ADD COLUMN IF NOT EXISTS provider_requests text,
    ADD COLUMN IF NOT EXISTS cost_checked_at timestamptz,
    ADD COLUMN IF NOT EXISTS unknown_at timestamptz;

CREATE OR REPLACE FUNCTION factory_work_item_funding_tickets_settled_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.status = 'settled' THEN
        IF TG_OP = 'DELETE' THEN
            RAISE EXCEPTION 'settled funding ticket % cannot be deleted', OLD.ticket_id
                USING ERRCODE = '23514';
        END IF;

        -- Settlement annotations may arrive after the charge, but the economic
        -- facts, identity, and any future unclassified fields are immutable.
        IF (to_jsonb(NEW) - ARRAY['settled_reason','provider_requests','cost_checked_at','updated_at'])
           IS DISTINCT FROM
           (to_jsonb(OLD) - ARRAY['settled_reason','provider_requests','cost_checked_at','updated_at']) THEN
            RAISE EXCEPTION 'settled funding ticket % is terminal and immutable', OLD.ticket_id
                USING ERRCODE = '23514';
        END IF;
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS factory_work_item_funding_tickets_settled_guard
    ON factory_work_item_funding_tickets;
CREATE TRIGGER factory_work_item_funding_tickets_settled_guard
    BEFORE UPDATE OR DELETE ON factory_work_item_funding_tickets
    FOR EACH ROW EXECUTE FUNCTION factory_work_item_funding_tickets_settled_guard();

CREATE TABLE IF NOT EXISTS factory_work_item_funding_reconciliations (
    ticket_id uuid PRIMARY KEY REFERENCES factory_work_item_funding_tickets (ticket_id),
    reserved_microusd bigint NOT NULL,
    actual_microusd bigint NOT NULL,
    true_microusd bigint,
    previous_status text NOT NULL,
    actor text NOT NULL,
    reason text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT factory_work_item_funding_reconciliation_amounts_check CHECK (
        actual_microusd BETWEEN 0 AND reserved_microusd
        AND (true_microusd IS NULL
             OR (true_microusd > reserved_microusd AND actual_microusd = reserved_microusd))
    ),
    CONSTRAINT factory_work_item_funding_reconciliation_text_check CHECK (actor <> '' AND reason <> '')
);

CREATE OR REPLACE FUNCTION factory_work_item_funding_reconciliations_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'factory_work_item_funding_reconciliations is append-only';
END;
$$;

CREATE OR REPLACE TRIGGER factory_work_item_funding_reconciliations_append_only
    BEFORE UPDATE OR DELETE OR TRUNCATE ON factory_work_item_funding_reconciliations
    FOR EACH STATEMENT EXECUTE FUNCTION factory_work_item_funding_reconciliations_append_only();
