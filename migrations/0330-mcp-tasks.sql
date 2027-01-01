CREATE TABLE IF NOT EXISTS public.scarlett_mcp_tasks (
    task_key text PRIMARY KEY,
    org_id text NOT NULL,
    project_id text NOT NULL,
    server_id text NOT NULL,
    surface text NOT NULL,
    workflow_name text NOT NULL,
    run_id text NOT NULL,
    principal_key text NOT NULL,
    client_label text,
    start_error text,
    cancelled_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL DEFAULT now(),
    expires_at timestamp with time zone NOT NULL,
    UNIQUE (workflow_name, run_id)
);

CREATE INDEX IF NOT EXISTS scarlett_mcp_tasks_project_idx
    ON public.scarlett_mcp_tasks (org_id, project_id, server_id, created_at DESC, task_key DESC);
