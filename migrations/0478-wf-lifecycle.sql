ALTER TABLE public.scarlett_mcp_tasks
    ADD COLUMN IF NOT EXISTS owner_id text,
    ADD COLUMN IF NOT EXISTS lease_until timestamp with time zone,
    ADD COLUMN IF NOT EXISTS started_at timestamp with time zone;

CREATE INDEX IF NOT EXISTS scarlett_mcp_tasks_recovery_idx
    ON public.scarlett_mcp_tasks (lease_until)
    WHERE started_at IS NULL AND start_error IS NULL AND cancelled_at IS NULL;

CREATE TABLE IF NOT EXISTS public.scarlett_trace_score_jobs (
    id text PRIMARY KEY,
    org_id text NOT NULL,
    user_id text NOT NULL,
    project_id text,
    scorer_id text NOT NULL,
    trace_id text NOT NULL,
    span_id text,
    status text NOT NULL,
    failure text,
    owner_id text NOT NULL,
    lease_until timestamp with time zone NOT NULL,
    created_at timestamp with time zone NOT NULL DEFAULT now(),
    updated_at timestamp with time zone NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS scarlett_trace_score_jobs_trace_idx
    ON public.scarlett_trace_score_jobs (org_id, user_id, trace_id, created_at);

CREATE INDEX IF NOT EXISTS scarlett_trace_score_jobs_recovery_idx
    ON public.scarlett_trace_score_jobs (lease_until)
    WHERE status IN ('accepted', 'running');

CREATE INDEX IF NOT EXISTS scarlett_trace_score_jobs_owner_idx
    ON public.scarlett_trace_score_jobs (owner_id)
    WHERE status IN ('accepted', 'running');
