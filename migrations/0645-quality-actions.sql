CREATE TABLE IF NOT EXISTS factory_quality_actions (
    org_id text NOT NULL,
    project_id text NOT NULL,
    run_id text NOT NULL,
    work_item_id text NOT NULL,
    task_id uuid NOT NULL,
    generation bigint,
    attempt bigint NOT NULL CHECK (attempt > 0),
    cause text NOT NULL,
    action text NOT NULL,
    clause text,
    cost_usd numeric CHECK (cost_usd >= 0),
    terminal boolean NOT NULL,
    occurred_at timestamptz NOT NULL,
    PRIMARY KEY (org_id,project_id,run_id)
);
CREATE INDEX IF NOT EXISTS factory_quality_actions_daily ON factory_quality_actions
    (org_id,project_id,occurred_at DESC);
CREATE INDEX IF NOT EXISTS factory_quality_actions_retry ON factory_quality_actions
    (org_id,project_id,task_id,attempt DESC);
ALTER TABLE factory_station_escalations DROP CONSTRAINT IF EXISTS factory_station_escalations_cause_check;
ALTER TABLE factory_station_escalations ADD CONSTRAINT factory_station_escalations_cause_check
    CHECK (cause IN ('cheap_limit','repeated_evidence','continued_failure','test_oscillation'));
