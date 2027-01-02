CREATE TABLE IF NOT EXISTS public.factory_goal_outcome_samples (
    id bigserial PRIMARY KEY,
    org_id text NOT NULL,
    project_id text NOT NULL,
    objective_id text NOT NULL,
    key_result_id text NOT NULL,
    work_item_id text NOT NULL,
    commit_id text NOT NULL,
    value double precision NOT NULL CHECK (value > '-Infinity'::float8 AND value < 'Infinity'::float8),
    sampled_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (org_id, project_id, objective_id, key_result_id, work_item_id, commit_id)
);
