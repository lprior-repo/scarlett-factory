CREATE TABLE IF NOT EXISTS factory_work_item_attempt_archive (
    pending_start_id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    parent text NOT NULL,
    observed_parent text NOT NULL,
    boundary text NOT NULL,
    outcome text NOT NULL,
    terminal_reason text,
    lease_owner text NOT NULL,
    claim_generation bigint NOT NULL,
    effect_history jsonb NOT NULL,
    available_at timestamptz NOT NULL,
    retired_at timestamptz NOT NULL,
    PRIMARY KEY (pending_start_id, work_item_generation, attempt_ordinal),
    CONSTRAINT factory_work_item_attempt_archive_generation_check
        CHECK (work_item_generation > 0 AND attempt_ordinal > 0 AND claim_generation > 0),
    CONSTRAINT factory_work_item_attempt_archive_parent_check
        CHECK (length(parent) BETWEEN 1 AND 512 AND length(observed_parent) BETWEEN 1 AND 512),
    CONSTRAINT factory_work_item_attempt_archive_boundary_check
        CHECK (boundary IN ('seal', 'deliver')),
    CONSTRAINT factory_work_item_attempt_archive_outcome_check
        CHECK (outcome IN ('retrying', 'exhausted-generation', 'exhausted-budget')),
    CONSTRAINT factory_work_item_attempt_archive_reason_check
        CHECK ((outcome = 'retrying' AND terminal_reason IS NULL)
            OR (outcome = 'exhausted-generation' AND terminal_reason = 'generation-exhausted')
            OR (outcome = 'exhausted-budget' AND terminal_reason = 'budget-exhausted'))
);

DO $migration$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'factory_work_item_attempt_archive'::regclass
          AND conname = 'factory_work_item_attempt_archive_time_order_check'
    ) THEN
        ALTER TABLE factory_work_item_attempt_archive
            ADD CONSTRAINT factory_work_item_attempt_archive_time_order_check
            CHECK ((outcome = 'retrying' AND available_at >= retired_at)
                OR (outcome IN ('exhausted-generation', 'exhausted-budget')
                    AND available_at <= retired_at));
    END IF;
END
$migration$;

CREATE OR REPLACE FUNCTION factory_work_item_attempt_archive_reject_mutation()
RETURNS trigger
LANGUAGE plpgsql
AS $function$
BEGIN
    RAISE EXCEPTION 'factory_work_item_attempt_archive is append-only'
        USING ERRCODE = '23514';
END
$function$;

DROP TRIGGER IF EXISTS factory_work_item_attempt_archive_reject_mutation
    ON factory_work_item_attempt_archive;

CREATE TRIGGER factory_work_item_attempt_archive_reject_mutation
    BEFORE UPDATE OR DELETE ON factory_work_item_attempt_archive
    FOR EACH ROW
    EXECUTE FUNCTION factory_work_item_attempt_archive_reject_mutation();

CREATE OR REPLACE FUNCTION factory_attempt_archive_terminal_guard()
RETURNS trigger
LANGUAGE plpgsql
AS $function$
BEGIN
    PERFORM pg_advisory_xact_lock(
        hashtextextended(NEW.pending_start_id::text, 0)
    );

    IF EXISTS (
        SELECT 1
        FROM factory_work_item_attempt_archive
        WHERE pending_start_id = NEW.pending_start_id
          AND outcome IN ('exhausted-generation', 'exhausted-budget')
    ) THEN
        RAISE EXCEPTION
            'pending start % already reached an absorbing terminal outcome',
            NEW.pending_start_id
            USING ERRCODE = '23514';
    END IF;

    RETURN NEW;
END
$function$;

DROP TRIGGER IF EXISTS factory_attempt_archive_terminal_guard
    ON factory_work_item_attempt_archive;

CREATE TRIGGER factory_attempt_archive_terminal_guard
    BEFORE INSERT ON factory_work_item_attempt_archive
    FOR EACH ROW
    EXECUTE FUNCTION factory_attempt_archive_terminal_guard();

CREATE INDEX IF NOT EXISTS factory_work_item_attempt_archive_scope_idx
    ON factory_work_item_attempt_archive
       (org_id, factory_project_id, work_item_id, retired_at);
