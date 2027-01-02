ALTER TABLE public.scarlett_threads ADD COLUMN IF NOT EXISTS project_id uuid;

UPDATE public.scarlett_threads
SET project_id = (SELECT id FROM public.factory_projects)
WHERE project_id IS NULL
  AND (SELECT count(*) FROM public.factory_projects) = 1;

CREATE INDEX IF NOT EXISTS scarlett_threads_project_resource_idx
    ON public.scarlett_threads (project_id, "resourceId", "createdAt" DESC);
