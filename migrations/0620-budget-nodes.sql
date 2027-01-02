ALTER TABLE factory_cost_budgets
    ADD COLUMN IF NOT EXISTS owner_scope boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS work_item_id text;
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_constraint WHERE conrelid='factory_cost_budgets'::regclass AND conname='factory_cost_budget_node') THEN
        ALTER TABLE factory_cost_budgets ADD CONSTRAINT factory_cost_budget_node CHECK (
            (NOT owner_scope AND work_item_id IS NULL) OR
            (goal_id IS NULL AND owner_scope=(work_item_id IS NULL) AND period='daily' AND unit='calls'
                AND tier IN ('mid','smart') AND (work_item_id IS NULL OR length(trim(work_item_id)) BETWEEN 1 AND 256))
        );
    END IF;
END $$;
CREATE UNIQUE INDEX IF NOT EXISTS factory_cost_budgets_node_unique ON factory_cost_budgets
    (org_id,project_id,coalesce(goal_id,''),coalesce(work_item_id,''),tier,period,unit) WHERE NOT owner_scope;
CREATE UNIQUE INDEX IF NOT EXISTS factory_cost_budgets_owner_unique ON factory_cost_budgets
    (org_id,owner_id,tier) WHERE owner_scope;
DO $$
BEGIN
    IF EXISTS (SELECT FROM pg_index WHERE indexrelid=to_regclass('factory_cost_budgets_scope_unique') AND indpred IS NULL) THEN
        DROP INDEX factory_cost_budgets_scope_unique;
    END IF;
END $$;
CREATE UNIQUE INDEX IF NOT EXISTS factory_cost_budgets_scope_unique ON factory_cost_budgets
    (org_id,project_id,coalesce(goal_id,''),tier,period,unit) WHERE NOT owner_scope AND work_item_id IS NULL;
ALTER TABLE factory_cost_dispatch_context ADD COLUMN IF NOT EXISTS goal_id text;
ALTER TABLE factory_cost_approvals ADD COLUMN IF NOT EXISTS blocked_goal_id text,
    ADD COLUMN IF NOT EXISTS provider_call boolean NOT NULL DEFAULT false;
CREATE INDEX IF NOT EXISTS factory_cost_approvals_goal_idx ON factory_cost_approvals
    (org_id,project_id,blocked_goal_id,expires_at) WHERE status IN ('pending','approved') AND consumed_at IS NULL;
