ALTER TABLE public.factory_experiments ADD COLUMN IF NOT EXISTS signal_produced_at timestamptz;

UPDATE public.factory_experiments AS experiment
SET signal_produced_at = sample.sampled_at
FROM public.factory_goal_outcome_samples AS sample
WHERE experiment.signal_produced_at IS NULL AND experiment.trigger_sample_id = sample.id
  AND experiment.org_id = sample.org_id AND experiment.project_id = sample.project_id;
