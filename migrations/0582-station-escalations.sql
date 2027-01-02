CREATE TABLE IF NOT EXISTS factory_station_escalations (
    run_id text PRIMARY KEY,
    org_id text NOT NULL,
    project_id text NOT NULL,
    work_item_id text NOT NULL,
    role text NOT NULL,
    pending_start_id uuid NOT NULL REFERENCES factory_pending_starts(id),
    contract_version integer,
    failure_class text,
    failed_clause text,
    cause text NOT NULL CHECK (cause IN ('cheap_limit', 'repeated_evidence', 'continued_failure')),
    remaining_microusd bigint CHECK (remaining_microusd >= 0),
    evidence jsonb NOT NULL DEFAULT '[]',
    created_at timestamptz NOT NULL DEFAULT statement_timestamp()
);
ALTER TABLE factory_station_escalations
    ADD COLUMN IF NOT EXISTS remaining_microusd bigint CHECK (remaining_microusd >= 0),
    ADD COLUMN IF NOT EXISTS evidence jsonb NOT NULL DEFAULT '[]';
CREATE INDEX IF NOT EXISTS factory_station_escalations_work_idx
    ON factory_station_escalations(org_id, project_id, work_item_id, role, created_at DESC);
