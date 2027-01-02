CREATE TABLE IF NOT EXISTS public.factory_improvement_decisions (
    org_id text NOT NULL,
    project_id text NOT NULL,
    objective_id text NOT NULL,
    objective_since timestamptz NOT NULL,
    decision text NOT NULL CHECK (decision IN ('keep', 'change', 'roll_back')),
    decided_by text NOT NULL,
    decided_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, project_id, objective_id, objective_since)
);
