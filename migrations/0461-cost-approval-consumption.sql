CREATE TABLE IF NOT EXISTS factory_cost_approval_consumptions (
    approval_id uuid PRIMARY KEY REFERENCES factory_cost_approvals(id),
    pending_start_id uuid NOT NULL UNIQUE,
    budget_id uuid NOT NULL REFERENCES factory_cost_budgets(id),
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    consumed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (pending_start_id, work_item_generation, attempt_ordinal)
);

ALTER TABLE factory_cost_approvals
    ADD COLUMN IF NOT EXISTS consumed_at timestamptz;

UPDATE factory_cost_approvals
SET expires_at = created_at + interval '15 minutes'
WHERE expires_at IS NULL;

ALTER TABLE factory_cost_approvals
    ALTER COLUMN expires_at SET NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS factory_cost_approvals_start_pending_unique
    ON factory_cost_approvals (pending_start_id)
    WHERE status = 'pending' AND pending_start_id IS NOT NULL;
