CREATE TABLE IF NOT EXISTS public.factory_accepted_goal_runs (
    org_id text NOT NULL,
    project_id text NOT NULL,
    objective_id text NOT NULL,
    key_result_id text NOT NULL,
    run_id text NOT NULL,
    assessor text NOT NULL,
    accepted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, project_id, objective_id, key_result_id, run_id)
);
CREATE INDEX IF NOT EXISTS factory_accepted_goal_runs_run_idx
    ON public.factory_accepted_goal_runs (org_id, project_id, run_id);
