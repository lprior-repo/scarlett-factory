ALTER TABLE public.factory_goal_outcome_samples ADD COLUMN IF NOT EXISTS baseline_commit_id text;
ALTER TABLE public.factory_goal_outcome_samples ADD COLUMN IF NOT EXISTS expected_delta double precision;
ALTER TABLE public.factory_goal_outcome_samples ADD COLUMN IF NOT EXISTS budget_met boolean;
