ALTER TABLE public.scarlett_threads
    ADD COLUMN IF NOT EXISTS org_id text,
    ADD COLUMN IF NOT EXISTS project_id uuid;
ALTER TABLE public.scarlett_messages
    ADD COLUMN IF NOT EXISTS org_id text,
    ADD COLUMN IF NOT EXISTS project_id uuid;
ALTER TABLE public.scarlett_resources
    ADD COLUMN IF NOT EXISTS org_id text,
    ADD COLUMN IF NOT EXISTS project_id uuid;
ALTER TABLE public.scarlett_observational_memory
    ADD COLUMN IF NOT EXISTS org_id text,
    ADD COLUMN IF NOT EXISTS project_id uuid;
ALTER TABLE public.scarlett_thread_state
    ADD COLUMN IF NOT EXISTS org_id text,
    ADD COLUMN IF NOT EXISTS project_id uuid;
CREATE INDEX IF NOT EXISTS scarlett_threads_project_idx
    ON public.scarlett_threads (org_id, project_id, "updatedAt" DESC, id);
CREATE INDEX IF NOT EXISTS scarlett_threads_branch_parent_idx
    ON public.scarlett_threads (org_id, project_id, (metadata->>'__mastra_thread_branch_parent'))
    WHERE metadata->>'__mastra_thread_branch_parent' IS NOT NULL;
CREATE INDEX IF NOT EXISTS scarlett_messages_project_thread_idx
    ON public.scarlett_messages (org_id, project_id, thread_id, "createdAt" DESC, id);
CREATE INDEX IF NOT EXISTS scarlett_resources_project_idx
    ON public.scarlett_resources (org_id, project_id, id);
CREATE INDEX IF NOT EXISTS scarlett_observational_memory_project_idx
    ON public.scarlett_observational_memory (org_id, project_id, "lookupKey");
CREATE INDEX IF NOT EXISTS scarlett_thread_state_project_idx
    ON public.scarlett_thread_state (org_id, project_id, "threadId");
