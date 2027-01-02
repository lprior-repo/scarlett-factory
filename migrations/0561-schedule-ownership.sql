
UPDATE public.scarlett_schedule_triggers t
SET org_id = p.org_id,
    project_id = p.id,
    schedule_id = 'ma18:' || encode(convert_to(p.org_id, 'UTF8'), 'hex') || ':' || replace(p.id::text, '-', '') || ':' || s.id,
    id = 'ma18:' || encode(convert_to(p.org_id, 'UTF8'), 'hex') || ':' || replace(p.id::text, '-', '') || ':' || t.id,
    parent_trigger_id = CASE WHEN t.parent_trigger_id IS NULL THEN NULL ELSE 'ma18:' || encode(convert_to(p.org_id, 'UTF8'), 'hex') || ':' || replace(p.id::text, '-', '') || ':' || t.parent_trigger_id END,
    outcome = CASE
        WHEN t.outcome IN ('native-agent-pending', 'pending') AND t.run_id IS NULL THEN 'pending'
        WHEN t.outcome IN ('native-agent-pending', 'native-agent-running', 'native-agent-detached-running', 'pending', 'running') THEN 'failed'
        ELSE t.outcome
    END,
    error = CASE
        WHEN t.outcome IN ('native-agent-pending', 'pending') AND t.run_id IS NULL THEN NULL
        WHEN t.outcome IN ('native-agent-pending', 'native-agent-running', 'native-agent-detached-running', 'pending', 'running')
            THEN 'Execution interrupted; outcome unknown after ownership migration'
        ELSE t.error
    END,
    metadata = CASE WHEN t.outcome IN ('native-agent-pending', 'native-agent-running', 'native-agent-detached-running') THEN NULL ELSE t.metadata END,
    claim_id = COALESCE(t.claim_id, t.id)
FROM public.scarlett_schedules s
JOIN public.projects p ON p.id::text = s.target->>'projectId'
WHERE t.schedule_id = s.id AND t.org_id IS NULL AND t.project_id IS NULL
  AND s.org_id IS NULL AND s.project_id IS NULL;

UPDATE public.scarlett_schedules s
SET org_id = p.org_id,
    project_id = p.id,
    id = 'ma18:' || encode(convert_to(p.org_id, 'UTF8'), 'hex') || ':' || replace(p.id::text, '-', '') || ':' || s.id
FROM public.projects p
WHERE s.org_id IS NULL AND s.project_id IS NULL AND p.id::text = s.target->>'projectId';

UPDATE public.scarlett_schedules
SET status = 'paused', claim_id = NULL, claimed_at = NULL
WHERE org_id IS NULL OR project_id IS NULL;

UPDATE public.scarlett_schedule_triggers
SET outcome = 'failed', error = 'Schedule has no verified project owner', metadata = NULL
WHERE (org_id IS NULL OR project_id IS NULL)
  AND outcome IN ('native-agent-pending', 'native-agent-running', 'native-agent-detached-running', 'pending', 'running');
