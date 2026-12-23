CREATE TABLE IF NOT EXISTS public.controller_pending_invocations (
    thread_id text PRIMARY KEY REFERENCES public.scarlett_threads(id) ON DELETE CASCADE,
    resource_id text NOT NULL,
    session_id text NOT NULL,
    run_id text NOT NULL,
    call_id text NOT NULL,
    tool_name text NOT NULL,
    args jsonb NOT NULL,
    kind jsonb NOT NULL,
    checkpoint jsonb NOT NULL,
    route_authorization jsonb NOT NULL,
    owner_id text NOT NULL,
    dispatched boolean NOT NULL,
    phase text NOT NULL CHECK (phase IN ('waiting', 'answered', 'executing', 'interrupted')),
    answer jsonb,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS controller_pending_invocations_session ON public.controller_pending_invocations (session_id);
