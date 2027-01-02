ALTER TABLE factory_agent_calls ADD COLUMN IF NOT EXISTS work_item_id text,
    ADD COLUMN IF NOT EXISTS goal_id text, ADD COLUMN IF NOT EXISTS price_microusd bigint CHECK(price_microusd>=0);
CREATE TABLE IF NOT EXISTS factory_infrastructure_charges (
    org_id text NOT NULL, project_id uuid NOT NULL, event_id uuid NOT NULL,
    work_item_id text NOT NULL CHECK(length(trim(work_item_id)) BETWEEN 1 AND 256),
    goal_id text, recorded_by text NOT NULL, recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    category text NOT NULL CHECK(category IN ('electricity','startup','idle rental','storage','transfer')),
    microusd bigint CHECK(microusd > 0),
    PRIMARY KEY(org_id,project_id,event_id)
);
CREATE INDEX IF NOT EXISTS factory_infrastructure_charges_period ON factory_infrastructure_charges(org_id,project_id,recorded_at);
