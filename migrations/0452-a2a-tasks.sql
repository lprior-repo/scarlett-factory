CREATE TABLE IF NOT EXISTS public.scarlett_a2a_tasks (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    agent_id text NOT NULL,
    task_id text NOT NULL,
    context_id text NOT NULL,
    status text NOT NULL,
    task jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT scarlett_a2a_tasks_pkey PRIMARY KEY (org_id, project_id, agent_id, task_id)
);

CREATE INDEX IF NOT EXISTS scarlett_a2a_tasks_context_idx
    ON public.scarlett_a2a_tasks (org_id, project_id, agent_id, context_id, created_at, task_id);
CREATE INDEX IF NOT EXISTS scarlett_a2a_tasks_status_idx
    ON public.scarlett_a2a_tasks (org_id, project_id, agent_id, status, updated_at, task_id);
