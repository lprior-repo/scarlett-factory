CREATE INDEX IF NOT EXISTS scarlett_schedules_org_project_list_idx
    ON public.scarlett_schedules (org_id, project_id, created_at, id)
    WHERE org_id IS NOT NULL AND project_id IS NOT NULL;
