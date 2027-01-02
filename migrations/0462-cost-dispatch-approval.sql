CREATE TABLE IF NOT EXISTS factory_cost_approval_consumptions (
    approval_id uuid PRIMARY KEY REFERENCES factory_cost_approvals(id),
    pending_start_id uuid NOT NULL,
    budget_id uuid NOT NULL REFERENCES factory_cost_budgets(id),
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    consumed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

ALTER TABLE factory_cost_approvals
    ADD COLUMN IF NOT EXISTS consumed_at timestamptz,
    ADD COLUMN IF NOT EXISTS provider text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS model text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS grant_microusd bigint NOT NULL DEFAULT 0 CHECK (grant_microusd >= 0);

UPDATE factory_cost_approvals
SET expires_at = created_at + interval '15 minutes'
WHERE expires_at IS NULL;

ALTER TABLE factory_cost_approvals
    ALTER COLUMN expires_at SET NOT NULL;

DROP INDEX IF EXISTS factory_cost_approvals_start_pending_unique;

ALTER TABLE factory_cost_dispatch_context
    ADD COLUMN IF NOT EXISTS provider text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS model text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS grant_microusd bigint NOT NULL DEFAULT 0 CHECK (grant_microusd >= 0);

DO $$
DECLARE
    constraint_name text;
BEGIN
    FOR constraint_name IN
        SELECT conname FROM pg_constraint
        WHERE conrelid = 'factory_cost_approval_consumptions'::regclass AND contype = 'u'
    LOOP
        EXECUTE format('ALTER TABLE factory_cost_approval_consumptions DROP CONSTRAINT %I', constraint_name);
    END LOOP;
END $$;

ALTER TABLE factory_cost_approval_consumptions
    ADD CONSTRAINT factory_cost_approval_consumptions_attempt_budget_unique
    UNIQUE (pending_start_id, work_item_generation, attempt_ordinal, budget_id);

ALTER TABLE factory_cost_attempt_grants DROP CONSTRAINT factory_cost_attempt_grants_pkey;
ALTER TABLE factory_cost_attempt_grants
    ADD CONSTRAINT factory_cost_attempt_grants_pkey
    PRIMARY KEY (budget_id, pending_start_id, work_item_generation, attempt_ordinal, period_from, period_to);
