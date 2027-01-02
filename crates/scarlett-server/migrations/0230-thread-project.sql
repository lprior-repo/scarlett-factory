ALTER TABLE public.scarlett_threads ADD COLUMN IF NOT EXISTS project_id uuid;

UPDATE public.scarlett_threads AS thread
SET project_id = project.id
FROM public.factory_projects AS project
WHERE thread.project_id IS NULL
  AND (SELECT count(*) FROM public.factory_projects) = 1;

CREATE INDEX IF NOT EXISTS scarlett_threads_project_resource_idx
    ON public.scarlett_threads (project_id, "resourceId", "createdAt" DESC);
