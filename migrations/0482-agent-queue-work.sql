CREATE TABLE IF NOT EXISTS public.scarlett_agent_queue (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    run_id text NOT NULL,
    agent_id text NOT NULL,
    owner text NOT NULL,
    resource_id text NOT NULL,
    thread_id text NOT NULL,
    signal_id text NOT NULL,
    signal jsonb NOT NULL,
    input jsonb NOT NULL,
    expose_signal boolean NOT NULL DEFAULT false,
    status text NOT NULL DEFAULT 'pending',
    attempts integer NOT NULL DEFAULT 0,
    attempt_id uuid NOT NULL,
    lease_until timestamptz,
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, run_id)
);

CREATE INDEX IF NOT EXISTS scarlett_agent_queue_due_idx
    ON public.scarlett_agent_queue (org_id, project_id, next_attempt_at, created_at)
    WHERE status = 'pending';

CREATE INDEX IF NOT EXISTS scarlett_agent_queue_lease_idx
    ON public.scarlett_agent_queue (lease_until)
    WHERE status = 'running';
