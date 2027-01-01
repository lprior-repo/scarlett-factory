ALTER TABLE public.scarlett_channel_config ADD COLUMN IF NOT EXISTS org_id text;
ALTER TABLE public.scarlett_channel_config ADD COLUMN IF NOT EXISTS factory_project_id text;
ALTER TABLE public.scarlett_channel_installations ADD COLUMN IF NOT EXISTS org_id text;
ALTER TABLE public.scarlett_channel_installations ADD COLUMN IF NOT EXISTS factory_project_id text;
CREATE INDEX IF NOT EXISTS idx_channel_installations_project
    ON public.scarlett_channel_installations USING btree (org_id, factory_project_id, platform, "agentId");
CREATE INDEX IF NOT EXISTS idx_channel_config_project
    ON public.scarlett_channel_config USING btree (org_id, factory_project_id, platform);
CREATE TABLE IF NOT EXISTS public.scarlett_a2a_tasks (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    agent_id text NOT NULL,
    task_id text NOT NULL,
    context_id text NOT NULL,
    status text NOT NULL,
    task jsonb NOT NULL,
    version bigint NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT scarlett_a2a_tasks_pkey PRIMARY KEY (org_id, factory_project_id, agent_id, task_id)
);
CREATE INDEX IF NOT EXISTS idx_a2a_tasks_project_context
    ON public.scarlett_a2a_tasks USING btree (org_id, factory_project_id, agent_id, context_id, updated_at);
CREATE INDEX IF NOT EXISTS idx_a2a_tasks_project_status
    ON public.scarlett_a2a_tasks USING btree (org_id, factory_project_id, agent_id, status, updated_at);
CREATE TABLE IF NOT EXISTS public.scarlett_a2a_push_configs (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    agent_id text NOT NULL,
    task_id text NOT NULL,
    config_id text NOT NULL,
    config jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT scarlett_a2a_push_configs_pkey PRIMARY KEY (org_id, factory_project_id, agent_id, task_id, config_id),
    CONSTRAINT scarlett_a2a_push_configs_task_fk FOREIGN KEY (org_id, factory_project_id, agent_id, task_id)
        REFERENCES public.scarlett_a2a_tasks (org_id, factory_project_id, agent_id, task_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_a2a_push_configs_task
    ON public.scarlett_a2a_push_configs USING btree (org_id, factory_project_id, agent_id, task_id);
