CREATE TABLE IF NOT EXISTS public.scarlett_post_merge_quality_actions (
    org_id text NOT NULL,
    project_id text NOT NULL,
    source_check_id uuid NOT NULL,
    action text NOT NULL CHECK (action IN ('revert_or_fix_within_budget','reconsider_outcome','stop_area_for_regression','request_budget_approval')),
    clause_id text,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id,project_id,source_check_id)
);
CREATE INDEX IF NOT EXISTS scarlett_post_merge_quality_actions_day ON public.scarlett_post_merge_quality_actions
    (org_id,project_id,created_at DESC);
