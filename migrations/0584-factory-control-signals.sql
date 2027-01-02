ALTER TABLE public.factory_experiments ADD COLUMN IF NOT EXISTS trigger_sample_id bigint;
CREATE UNIQUE INDEX IF NOT EXISTS factory_experiments_trigger_sample
    ON public.factory_experiments (org_id, project_id, trigger_sample_id) WHERE trigger_sample_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS goal_outcome_samples_control_window ON public.factory_goal_outcome_samples
    (org_id, project_id, objective_id, key_result_id, sampled_at DESC, id DESC);
