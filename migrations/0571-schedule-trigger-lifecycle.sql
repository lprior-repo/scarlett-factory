ALTER TABLE public.scarlett_schedules
    ADD COLUMN IF NOT EXISTS generation UUID NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE public.scarlett_schedule_triggers
    ADD COLUMN IF NOT EXISTS schedule_generation UUID,
    ADD COLUMN IF NOT EXISTS owner_user_id TEXT;

UPDATE public.scarlett_schedule_triggers AS t
SET schedule_generation = s.generation,
    owner_user_id = s.owner_user_id
FROM public.scarlett_schedules AS s
WHERE t.org_id = s.org_id AND t.project_id = s.project_id AND t.schedule_id = s.id
  AND t.schedule_generation IS NULL;

CREATE INDEX IF NOT EXISTS scarlett_schedule_triggers_owner_outstanding_idx
    ON public.scarlett_schedule_triggers (org_id, owner_user_id)
    WHERE outcome IN ('pending', 'running');
