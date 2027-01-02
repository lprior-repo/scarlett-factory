ALTER TABLE public.factory_goal_assessment_history ADD COLUMN IF NOT EXISTS operation_id text;
ALTER TABLE public.factory_goal_assessment_history ADD COLUMN IF NOT EXISTS run_id text;
CREATE UNIQUE INDEX IF NOT EXISTS factory_goal_assessment_operation_idx
    ON public.factory_goal_assessment_history (org_id, project_id, operation_id)
    WHERE operation_id IS NOT NULL;
