ALTER TABLE public.scarlett_workflow_runs ADD COLUMN IF NOT EXISTS project_id text;
ALTER TABLE public.scarlett_workflow_snapshot ADD COLUMN IF NOT EXISTS project_id text;
CREATE INDEX IF NOT EXISTS scarlett_workflow_runs_project_idx ON public.scarlett_workflow_runs USING btree (workflow_name, project_id, run_id);
UPDATE public.scarlett_workflow_runs AS r
SET project_id = public.scarlett_legacy_project_id(r."threadId", r."resourceId")
WHERE r.project_id IS NULL
  AND public.scarlett_legacy_project_id(r."threadId", r."resourceId") IS NOT NULL;
UPDATE public.scarlett_workflow_snapshot AS s
SET project_id = COALESCE(
    public.scarlett_legacy_project_id(public.scarlett_legacy_snapshot_thread(s.snapshot), s."resourceId"),
    r.project_id
)
FROM public.scarlett_workflow_runs AS r
WHERE s.workflow_name = r.workflow_name AND s.run_id = r.run_id
  AND s.project_id IS NULL
  AND COALESCE(
      public.scarlett_legacy_project_id(public.scarlett_legacy_snapshot_thread(s.snapshot), s."resourceId"),
      r.project_id
  ) IS NOT NULL;
UPDATE public.scarlett_workflow_snapshot AS s
SET project_id = public.scarlett_legacy_project_id(public.scarlett_legacy_snapshot_thread(s.snapshot), s."resourceId")
WHERE s.project_id IS NULL
  AND NOT EXISTS (
      SELECT 1 FROM public.scarlett_workflow_runs AS r
      WHERE r.workflow_name = s.workflow_name AND r.run_id = s.run_id
  )
  AND public.scarlett_legacy_project_id(public.scarlett_legacy_snapshot_thread(s.snapshot), s."resourceId") IS NOT NULL;
UPDATE public.scarlett_schedules AS s
SET target = jsonb_set(s.target, '{projectId}', to_jsonb(public.scarlett_legacy_project_id(s.target ->> 'threadId', s.target ->> 'resourceId')), true)
WHERE s.target ->> 'type' = 'workflow'
  AND NULLIF(s.target ->> 'projectId', '') IS NULL
  AND public.scarlett_legacy_project_id(s.target ->> 'threadId', s.target ->> 'resourceId') IS NOT NULL;
UPDATE public.scarlett_schedules AS s
SET status = 'paused',
    next_fire_at = s.next_fire_at + 60000,
    metadata = jsonb_set(
        COALESCE(s.metadata, '{}'::jsonb),
        '{scarlettLegacyProjectError}',
        to_jsonb('project could not be determined; set target.projectId before resuming'::text),
        true
    )
WHERE s.target ->> 'type' = 'workflow'
  AND NULLIF(s.target ->> 'projectId', '') IS NULL
  AND s.status = 'active';
