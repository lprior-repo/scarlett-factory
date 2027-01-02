ALTER TABLE factory_cost_approvals ADD COLUMN IF NOT EXISTS agent_call_id uuid;
CREATE INDEX IF NOT EXISTS factory_cost_approvals_agent_call_idx
    ON factory_cost_approvals (agent_call_id, budget_id) WHERE agent_call_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS factory_agent_calls_identity_idx ON factory_agent_calls (call_id);
