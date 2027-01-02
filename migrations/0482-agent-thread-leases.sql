CREATE TABLE IF NOT EXISTS public.scarlett_agent_thread_leases (
    org_id text,
    project_id uuid,
    agent_id text NOT NULL,
    resource_id text NOT NULL DEFAULT '',
    thread_id text NOT NULL,
    owner uuid NOT NULL,
    run_id text NOT NULL,
    fence bigint NOT NULL,
    expires_at timestamptz NOT NULL,
    abort_requested boolean NOT NULL DEFAULT false
);

ALTER TABLE public.scarlett_agent_thread_leases
    ADD COLUMN IF NOT EXISTS org_id text,
    ADD COLUMN IF NOT EXISTS project_id uuid;

DO $$
DECLARE
    constraint_name text;
BEGIN
    SELECT conname INTO constraint_name
    FROM pg_constraint
    WHERE conrelid = 'public.scarlett_agent_thread_leases'::regclass
      AND contype = 'p';
    IF constraint_name IS NOT NULL THEN
        EXECUTE format(
            'ALTER TABLE public.scarlett_agent_thread_leases DROP CONSTRAINT %I',
            constraint_name
        );
    END IF;
    ALTER TABLE public.scarlett_agent_thread_leases
        DROP CONSTRAINT IF EXISTS scarlett_agent_thread_leases_scope_key;
    ALTER TABLE public.scarlett_agent_thread_leases
        ADD CONSTRAINT scarlett_agent_thread_leases_scope_key
        UNIQUE NULLS NOT DISTINCT (org_id, project_id, agent_id, resource_id, thread_id);
END $$;
