ALTER TABLE flow.step
    ADD COLUMN IF NOT EXISTS started_at timestamptz,
    ADD COLUMN IF NOT EXISTS finished_at timestamptz;

CREATE INDEX IF NOT EXISTS step_active_times
    ON flow.step (run_id, execution, started_at)
    WHERE state = 'running';
