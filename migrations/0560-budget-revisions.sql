CREATE TABLE IF NOT EXISTS public.factory_cost_budget_history (
    budget_id uuid NOT NULL REFERENCES public.factory_cost_budgets(id),
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    revision bigint NOT NULL,
    limit_amount bigint NOT NULL,
    recorded_at timestamptz NOT NULL,
    PRIMARY KEY (budget_id, revision)
);
CREATE INDEX IF NOT EXISTS factory_cost_budget_history_period_idx ON public.factory_cost_budget_history (org_id, project_id, recorded_at, budget_id);
