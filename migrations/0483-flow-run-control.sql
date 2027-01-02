CREATE TABLE IF NOT EXISTS flow.run_control (
    run_id uuid PRIMARY KEY REFERENCES flow.run ON DELETE CASCADE,
    command text NOT NULL CHECK (command IN ('pause', 'unpause')),
    requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    acknowledged_at timestamptz
);

CREATE INDEX IF NOT EXISTS run_control_pending
    ON flow.run_control (run_id)
    WHERE acknowledged_at IS NULL;
