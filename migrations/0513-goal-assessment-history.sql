CREATE TABLE IF NOT EXISTS public.factory_goal_assessment_history (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id text NOT NULL,
    project_id text NOT NULL,
    objective_id text NOT NULL,
    key_result_id text NOT NULL,
    objective_since timestamptz NOT NULL,
    assessor text NOT NULL,
    verdict text NOT NULL CHECK (verdict IN ('meets_expectation', 'needs_work')),
    assessed_at timestamptz NOT NULL
);
CREATE INDEX IF NOT EXISTS factory_goal_assessment_history_review_idx
    ON public.factory_goal_assessment_history (org_id, project_id, assessed_at DESC, id DESC);
