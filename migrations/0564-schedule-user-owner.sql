ALTER TABLE public.scarlett_schedules ADD COLUMN IF NOT EXISTS owner_user_id TEXT;

UPDATE public.scarlett_schedules s
SET owner_user_id = CASE
    WHEN s.target ? 'nativeScheduleCaller' THEN
        CASE WHEN s.target#>>'{nativeScheduleCaller,orgId}' = s.org_id
              AND jsonb_typeof(s.target#>'{nativeScheduleCaller,userId}') = 'string'
             THEN NULLIF(s.target#>>'{nativeScheduleCaller,userId}', '') END
    WHEN s.owner_type = 'user' THEN NULLIF(s.owner_id, '')
    WHEN s.org_id = 'local' AND p.created_by = 'local' THEN 'local'
END
FROM public.projects p
WHERE s.owner_user_id IS NULL AND p.id = s.project_id AND p.org_id = s.org_id;

UPDATE public.scarlett_schedules
SET status = 'paused', claim_id = NULL, claimed_at = NULL,
    metadata = (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END)
        || '{"pauseReason":"Schedule needs a user owner"}'::jsonb
WHERE owner_user_id IS NULL AND org_id IS NOT NULL AND project_id IS NOT NULL;

UPDATE public.scarlett_schedule_triggers t
SET outcome = 'failed', error = 'Schedule needs a user owner'
FROM public.scarlett_schedules s
WHERE s.owner_user_id IS NULL AND t.org_id = s.org_id AND t.project_id = s.project_id
  AND t.schedule_id = s.id AND t.outcome = 'pending';
