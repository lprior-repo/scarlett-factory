ALTER TABLE public.scarlett_workflow_runs ADD COLUMN IF NOT EXISTS project_id text;
ALTER TABLE public.scarlett_workflow_snapshot ADD COLUMN IF NOT EXISTS project_id text;
CREATE INDEX IF NOT EXISTS scarlett_workflow_runs_project_idx ON public.scarlett_workflow_runs USING btree (workflow_name, project_id, run_id);
