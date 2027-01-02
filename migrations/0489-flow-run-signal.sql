CREATE TABLE IF NOT EXISTS flow.run_signal (
    command_id uuid PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    execution integer NOT NULL CHECK (execution >= 0),
    firing bigint NOT NULL CHECK (firing > 0),
    attempt integer NOT NULL CHECK (attempt >= 0),
    claim_no bigint NOT NULL CHECK (claim_no >= 1),
    kind text NOT NULL CHECK (kind IN ('interrupt', 'steer')),
    stage text,
    text text,
    dedupe_key text NOT NULL CHECK (dedupe_key <> '' AND octet_length(dedupe_key) <= 1024),
    mode text NOT NULL DEFAULT 'cancel' CHECK (mode IN ('cancel', 'kill')),
    outcome text CHECK (
        outcome IS NULL
        OR outcome IN ('applied', 'duplicate', 'stale', 'unsupported', 'not_target', 'ended')
    ),
    requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    applied_at timestamptz,
    acked_at timestamptz,
    UNIQUE (run_id, dedupe_key),
    CHECK (applied_at IS NULL OR outcome IS NOT NULL),
    CHECK (acked_at IS NULL OR applied_at IS NOT NULL),
    CHECK (
        (kind = 'steer' AND stage IS NOT NULL AND text IS NOT NULL)
        OR kind = 'interrupt'
    )
);

ALTER TABLE flow.run_signal
    ADD COLUMN IF NOT EXISTS mode text NOT NULL DEFAULT 'cancel';

ALTER TABLE flow.run_signal DROP CONSTRAINT IF EXISTS run_signal_attempt_check;
ALTER TABLE flow.run_signal
    ADD CONSTRAINT run_signal_attempt_check CHECK (attempt >= 0);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.run_signal'::regclass AND conname = 'run_signal_mode_check'
    ) THEN
        ALTER TABLE flow.run_signal
            ADD CONSTRAINT run_signal_mode_check CHECK (mode IN ('cancel', 'kill'));
    END IF;
END
$$;

CREATE INDEX IF NOT EXISTS run_signal_pending
    ON flow.run_signal (run_id, requested_at, command_id)
    WHERE acked_at IS NULL;

CREATE INDEX IF NOT EXISTS run_signal_claim
    ON flow.run_signal (run_id, execution, firing, attempt, claim_no)
    WHERE acked_at IS NULL;
