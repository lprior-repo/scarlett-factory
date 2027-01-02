CREATE TABLE IF NOT EXISTS public.scarlett_agent_thread_leases (
    agent_id text NOT NULL,
    resource_id text NOT NULL DEFAULT '',
    thread_id text NOT NULL,
    owner uuid NOT NULL,
    run_id text NOT NULL,
    fence bigint NOT NULL,
    expires_at timestamptz NOT NULL,
    abort_requested boolean NOT NULL DEFAULT false,
    PRIMARY KEY (agent_id, resource_id, thread_id)
);
