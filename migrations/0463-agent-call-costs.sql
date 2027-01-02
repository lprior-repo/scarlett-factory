CREATE TABLE IF NOT EXISTS factory_agent_calls (
    id uuid PRIMARY KEY,
    call_id uuid NOT NULL,
    budget_id uuid REFERENCES factory_cost_budgets(id),
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    agent_id text NOT NULL,
    run_id text NOT NULL,
    role text NOT NULL,
    tier text NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    requested_at timestamptz NOT NULL,
    cap bigint,
    state text NOT NULL CHECK (state IN ('reserved', 'settled', 'expired')),
    actual bigint,
    actual_at timestamptz,
    settled_at timestamptz,
    CHECK (cap IS NULL OR cap >= 0),
    CHECK ((state = 'reserved') = (actual IS NULL AND actual_at IS NULL AND settled_at IS NULL)),
    CHECK (state = 'reserved' OR actual >= 0),
    CHECK (state = 'reserved' OR actual_at IS NOT NULL),
    CHECK (state <> 'settled' OR (actual IS NOT NULL AND settled_at IS NOT NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_agent_calls_budget_unique ON factory_agent_calls
    (call_id, budget_id) WHERE budget_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS factory_agent_calls_passthrough_unique ON factory_agent_calls
    (call_id) WHERE budget_id IS NULL;
CREATE INDEX IF NOT EXISTS factory_agent_calls_budget_period_idx ON factory_agent_calls
    (budget_id, requested_at);
CREATE INDEX IF NOT EXISTS factory_agent_calls_project_idx ON factory_agent_calls
    (org_id, project_id, requested_at);
