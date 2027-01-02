ALTER TABLE public.scarlett_api_automation_runs
    ADD COLUMN IF NOT EXISTS workflow_source_resolved_sha text;
