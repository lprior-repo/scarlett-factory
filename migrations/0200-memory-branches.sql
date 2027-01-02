-- Memory branch lineage lives in columns, not only in metadata JSON keys.
-- Applied idempotently at every server startup by factory-fresh-schema.rs.
-- New databases get the columns here; databases that already ran the earlier
-- version of this file converge through 0201-memory-branch-columns.sql.
ALTER TABLE public.scarlett_threads
    ADD COLUMN IF NOT EXISTS org_id text,
    ADD COLUMN IF NOT EXISTS project_id uuid,
    ADD COLUMN IF NOT EXISTS "parentThreadId" text,
    ADD COLUMN IF NOT EXISTS "branchPointMessageId" text,
    ADD COLUMN IF NOT EXISTS "branchPointCreatedAt" timestamptz,
    ADD COLUMN IF NOT EXISTS "branchCreatedAt" timestamptz;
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

CREATE INDEX IF NOT EXISTS scarlett_threads_parent_thread_id_idx
    ON public.scarlett_threads ("parentThreadId")
    WHERE "parentThreadId" IS NOT NULL;
CREATE INDEX IF NOT EXISTS scarlett_threads_org_project_idx
    ON public.scarlett_threads (org_id, project_id);
CREATE INDEX IF NOT EXISTS scarlett_messages_org_project_idx
    ON public.scarlett_messages (org_id, project_id);
CREATE INDEX IF NOT EXISTS scarlett_resources_org_project_idx
    ON public.scarlett_resources (org_id, project_id);
CREATE INDEX IF NOT EXISTS scarlett_observational_memory_org_project_idx
    ON public.scarlett_observational_memory (org_id, project_id);
CREATE INDEX IF NOT EXISTS scarlett_thread_state_org_project_idx
    ON public.scarlett_thread_state (org_id, project_id);
