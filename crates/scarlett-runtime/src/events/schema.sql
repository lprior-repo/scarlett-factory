CREATE SCHEMA IF NOT EXISTS scarlett;

CREATE TABLE IF NOT EXISTS scarlett.kickoff_completion (
    run_id text PRIMARY KEY,
    owner_id text NOT NULL,
    at_ms bigint NOT NULL,
    outcome text NOT NULL CHECK (outcome IN ('complete', 'error', 'interrupted')),
    model text,
    failure_class text,
    tokens bigint,
    cost_usd double precision,
    allowance_spent boolean NOT NULL DEFAULT false
);
ALTER TABLE scarlett.kickoff_completion
    ADD COLUMN IF NOT EXISTS allowance_spent boolean NOT NULL DEFAULT false;

CREATE TABLE IF NOT EXISTS scarlett.kickoff_completion_telemetry (
    run_id text PRIMARY KEY REFERENCES scarlett.kickoff_completion(run_id)
        ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    attempt bigint NOT NULL,
    at_ms bigint NOT NULL,
    evidence jsonb NOT NULL CHECK (jsonb_typeof(evidence) = 'object' AND octet_length(evidence::text) <= 8192)
);

CREATE TABLE IF NOT EXISTS scarlett.kickoff_telemetry_drain (
    run_id text PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    attempt bigint NOT NULL,
    started_at_ms bigint,
    at_ms bigint NOT NULL,
    evidence jsonb NOT NULL CHECK (jsonb_typeof(evidence) = 'object' AND octet_length(evidence::text) <= 8192),
    outcome text NOT NULL CHECK (outcome IN ('complete', 'error', 'interrupted'))
);
ALTER TABLE scarlett.kickoff_telemetry_drain ADD COLUMN IF NOT EXISTS started_at_ms bigint;
CREATE INDEX IF NOT EXISTS kickoff_telemetry_drain_by_scope
    ON scarlett.kickoff_telemetry_drain (org_id, at_ms, run_id);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'scarlett.kickoff_completion_telemetry'::regclass
          AND confrelid = 'scarlett.kickoff_completion'::regclass
          AND conname = 'kickoff_completion_telemetry_run_id_fkey'
          AND contype = 'f' AND confdeltype = 'c'
    ) THEN
        ALTER TABLE scarlett.kickoff_completion_telemetry
            DROP CONSTRAINT IF EXISTS kickoff_completion_telemetry_run_id_fkey,
            ADD CONSTRAINT kickoff_completion_telemetry_run_id_fkey
                FOREIGN KEY (run_id) REFERENCES scarlett.kickoff_completion(run_id)
                ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;
    ELSIF EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'scarlett.kickoff_completion_telemetry'::regclass
          AND conname = 'kickoff_completion_telemetry_run_id_fkey' AND NOT convalidated
    ) THEN
        ALTER TABLE scarlett.kickoff_completion_telemetry
            VALIDATE CONSTRAINT kickoff_completion_telemetry_run_id_fkey;
    END IF;
END $$;

CREATE TABLE IF NOT EXISTS scarlett.kickoff_telemetry_drain (
    run_id text PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    attempt bigint NOT NULL,
    started_at_ms bigint,
    at_ms bigint NOT NULL,
    evidence jsonb NOT NULL CHECK (jsonb_typeof(evidence) = 'object' AND octet_length(evidence::text) <= 8192),
    outcome text NOT NULL CHECK (outcome IN ('complete', 'error', 'interrupted'))
);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_attribute
        WHERE attrelid = 'scarlett.kickoff_telemetry_drain'::regclass
          AND attname = 'started_at_ms' AND NOT attisdropped
    ) THEN
        ALTER TABLE scarlett.kickoff_telemetry_drain ADD COLUMN started_at_ms bigint;
    END IF;
END $$;
CREATE INDEX IF NOT EXISTS kickoff_telemetry_drain_by_scope
    ON scarlett.kickoff_telemetry_drain (org_id, at_ms, run_id);

DO $$
BEGIN
    IF to_regclass('scarlett.event') IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = to_regclass('scarlett.event') AND conname = 'event_kind_check'
          AND pg_get_constraintdef(oid) LIKE '%''stage_enter''%'
          AND pg_get_constraintdef(oid) LIKE '%''stage_exit''%'
          AND pg_get_constraintdef(oid) LIKE '%''run_start''%'
          AND pg_get_constraintdef(oid) LIKE '%''run_end''%'
          AND pg_get_constraintdef(oid) LIKE '%''publish''%'
    ) THEN
        ALTER TABLE scarlett.event
            DROP CONSTRAINT IF EXISTS event_kind_check,
            ADD CONSTRAINT event_kind_check
                CHECK (kind IN ('stage_enter', 'stage_exit', 'run_start', 'run_end', 'publish'));
    END IF;
END $$;

DO $$
BEGIN
    IF to_regclass('scarlett.event') IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = to_regclass('scarlett.event') AND conname = 'event_run_id_check'
          AND pg_get_constraintdef(oid) LIKE '%''publish''%'
    ) THEN
        ALTER TABLE scarlett.event
            DROP CONSTRAINT IF EXISTS event_run_id_check,
            DROP CONSTRAINT IF EXISTS event_check3,
            ADD CONSTRAINT event_run_id_check
                CHECK ((kind IN ('run_start', 'run_end', 'publish')) = (run_id IS NOT NULL));
    END IF;
END $$;

CREATE TABLE IF NOT EXISTS scarlett.event (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    idem_key text NOT NULL UNIQUE,
    kind text NOT NULL CHECK (kind IN ('stage_enter', 'stage_exit', 'run_start', 'run_end', 'publish')),
    at timestamptz NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    card_id text,
    work_item_id text,
    board text,
    phase text,
    actor text,
    run_id text,
    role text,
    attempt bigint,
    outcome text CHECK (outcome IN ('complete', 'error', 'interrupted', 'unknown')),
    failure_class text CHECK (failure_class IN (
        'contract_ambiguous', 'contract_wrong', 'model_capability', 'missing_context', 'flaky_test',
        'env_failure', 'merge_conflict', 'wrong_route', 'review_disagreement', 'hypothesis_refuted'
    )),
    model text,
    tokens bigint CHECK (tokens >= 0),
    cost_usd numeric(14, 6) CHECK (cost_usd >= 0),
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    CHECK ((kind = 'run_end') = (outcome IS NOT NULL)),
    CHECK (failure_class IS NULL OR outcome = 'error'),
    CHECK ((kind IN ('stage_enter', 'stage_exit')) = (phase IS NOT NULL)),
    CONSTRAINT event_run_id_check
        CHECK ((kind IN ('run_start', 'run_end', 'publish')) = (run_id IS NOT NULL))
);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'scarlett.event'::regclass AND conname = 'event_kind_check'
          AND pg_get_constraintdef(oid) LIKE '%''stage_enter''%'
          AND pg_get_constraintdef(oid) LIKE '%''stage_exit''%'
          AND pg_get_constraintdef(oid) LIKE '%''run_start''%'
          AND pg_get_constraintdef(oid) LIKE '%''run_end''%'
          AND pg_get_constraintdef(oid) LIKE '%''publish''%'
    ) THEN
        ALTER TABLE scarlett.event
            DROP CONSTRAINT IF EXISTS event_kind_check,
            ADD CONSTRAINT event_kind_check
                CHECK (kind IN ('stage_enter', 'stage_exit', 'run_start', 'run_end', 'publish'));
    END IF;
END $$;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'scarlett.event'::regclass AND conname = 'event_outcome_check'
          AND pg_get_constraintdef(oid) LIKE '%''unknown''%'
    ) THEN
        ALTER TABLE scarlett.event
            DROP CONSTRAINT IF EXISTS event_outcome_check,
            ADD CONSTRAINT event_outcome_check
                CHECK (outcome IN ('complete', 'error', 'interrupted', 'unknown'));
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS event_project_at ON scarlett.event (org_id, factory_project_id, at);
CREATE INDEX IF NOT EXISTS event_work_item_at ON scarlett.event (work_item_id, at);
CREATE INDEX IF NOT EXISTS event_run ON scarlett.event (run_id) WHERE run_id IS NOT NULL;

CREATE OR REPLACE FUNCTION scarlett.refuse_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'scarlett.event is append-only';
END
$$;

CREATE OR REPLACE TRIGGER event_append_only
    BEFORE UPDATE OR DELETE ON scarlett.event
    FOR EACH ROW EXECUTE FUNCTION scarlett.refuse_change();

CREATE OR REPLACE TRIGGER event_no_truncate
    BEFORE TRUNCATE ON scarlett.event
    FOR EACH STATEMENT EXECUTE FUNCTION scarlett.refuse_change();

CREATE OR REPLACE FUNCTION scarlett.try_timestamptz(value text) RETURNS timestamptz
LANGUAGE plpgsql STABLE AS $$
BEGIN
    -- Only dated values: 'now', 'today' and 'infinity' also cast, and a row in
    -- this append-only table can never be corrected.
    IF value !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt ]' THEN
        RETURN NULL;
    END IF;
    RETURN value::timestamptz;
EXCEPTION WHEN others THEN
    RETURN NULL;
END
$$;

CREATE OR REPLACE FUNCTION scarlett.stage_moves(
    item_id text,
    org text,
    project text,
    work_item text,
    board_key text,
    history jsonb
) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE
    added bigint;
BEGIN
    IF jsonb_typeof(history) IS DISTINCT FROM 'array' THEN
        RETURN 0;
    END IF;
    INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, card_id, work_item_id, board, phase, actor)
    SELECT concat_ws(':', 'stage', item_id, s.stay->>'stage', s.stay->>'enteredAt', m.kind),
           m.kind, m.at, org, project, item_id, work_item, COALESCE(board_key, 'work'), s.stay->>'stage', m.actor
    FROM jsonb_array_elements(history) AS s(stay)
    CROSS JOIN LATERAL (VALUES
        ('stage_enter', scarlett.try_timestamptz(s.stay->>'enteredAt'), s.stay->>'by'),
        ('stage_exit', scarlett.try_timestamptz(s.stay->>'exitedAt'), s.stay->>'exitedBy')
    ) AS m(kind, at, actor)
    WHERE jsonb_typeof(s.stay) = 'object'
      AND jsonb_typeof(s.stay->'stage') = 'string'
      AND scarlett.try_timestamptz(s.stay->>'enteredAt') IS NOT NULL
      AND m.at IS NOT NULL
    ON CONFLICT (idem_key) DO NOTHING;
    GET DIAGNOSTICS added = ROW_COUNT;
    RETURN added;
END
$$;

CREATE OR REPLACE FUNCTION scarlett.record_stage_moves() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    BEGIN
        PERFORM scarlett.stage_moves(
            NEW.id::text, NEW.org_id, NEW.factory_project_id, NEW.work_item_id, NEW.board, NEW.stage_history
        );
    EXCEPTION WHEN others THEN
        RAISE WARNING 'scarlett stage events not recorded for card %: %', NEW.id, SQLERRM;
    END;
    RETURN NEW;
END
$$;

CREATE OR REPLACE TRIGGER scarlett_stage_moves
    AFTER INSERT OR UPDATE OF stage_history ON public.factory_board_items
    FOR EACH ROW EXECUTE FUNCTION scarlett.record_stage_moves();
