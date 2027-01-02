CREATE TABLE IF NOT EXISTS public.factory_goal_assessments (
    org_id text NOT NULL,
    project_id text NOT NULL,
    objective_id text NOT NULL CHECK (octet_length(objective_id) BETWEEN 1 AND 256),
    key_result_id text NOT NULL CHECK (octet_length(key_result_id) BETWEEN 1 AND 256),
    objective_since timestamptz NOT NULL,
    assessor text NOT NULL,
    verdict text NOT NULL CHECK (verdict IN ('meets_expectation', 'needs_work')),
    assessed_at timestamptz NOT NULL,
    PRIMARY KEY (org_id, project_id, objective_id, key_result_id)
);
