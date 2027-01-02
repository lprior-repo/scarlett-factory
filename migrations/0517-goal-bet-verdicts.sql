CREATE TABLE IF NOT EXISTS public.factory_goal_bet_verdicts (
    id bigserial PRIMARY KEY,
    org_id text NOT NULL,
    project_id text NOT NULL,
    objective_id text NOT NULL,
    objective_since timestamptz NOT NULL,
    work_item_id text NOT NULL,
    verdict text NOT NULL CHECK (verdict IN ('confirmed', 'refuted', 'inconclusive')),
    decided_by text NOT NULL,
    decided_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX IF NOT EXISTS factory_goal_bet_verdicts_scope_time ON public.factory_goal_bet_verdicts (org_id, project_id, decided_at, objective_id);
