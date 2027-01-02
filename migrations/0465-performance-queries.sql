CREATE INDEX IF NOT EXISTS factory_projects_org_updated_id_idx
    ON public.factory_projects (org_id, updated_at DESC, id ASC);
CREATE INDEX IF NOT EXISTS factory_work_items_id_text_idx
    ON public.factory_work_items ((id::text));
CREATE INDEX IF NOT EXISTS factory_project_repositories_id_text_idx
    ON public.factory_project_repositories ((id::text));
CREATE INDEX IF NOT EXISTS factory_project_source_control_connections_id_text_idx
    ON public.factory_project_source_control_connections ((id::text));
CREATE INDEX IF NOT EXISTS source_control_sessions_org_project_idx
    ON public.source_control_sessions (org_id, factory_project_id);
CREATE INDEX IF NOT EXISTS factory_open_runs_org_project_open_idx
    ON public.factory_open_runs (org_id, factory_project_id)
    WHERE closed_at IS NULL;
CREATE INDEX IF NOT EXISTS scarlett_api_run_alias_run_alias
    ON public.scarlett_api_run_alias (org, project_id, run_id, alias);
CREATE INDEX IF NOT EXISTS scarlett_messages_physical_order_idx
    ON public.scarlett_messages (
        thread_id,
        "resourceId",
        org_id,
        project_id,
        (COALESCE("createdAtZ", "createdAt" AT TIME ZONE 'UTC')),
        id
    );
