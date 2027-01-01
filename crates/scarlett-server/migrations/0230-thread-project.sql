ALTER TABLE public.scarlett_threads ADD COLUMN IF NOT EXISTS project_id uuid;

CREATE INDEX IF NOT EXISTS scarlett_threads_project_resource_idx
    ON public.scarlett_threads (project_id, "resourceId", "createdAt" DESC);
