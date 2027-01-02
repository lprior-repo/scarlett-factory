CREATE TABLE IF NOT EXISTS public.scarlett_remote_sandboxes (
    id uuid PRIMARY KEY,
    provider text NOT NULL CHECK (provider IN ('docker', 'daytona')),
    native_id text CHECK (octet_length(native_id) BETWEEN 1 AND 4096),
    org_id text NOT NULL CHECK (octet_length(org_id) BETWEEN 1 AND 256),
    project_id uuid NOT NULL,
    run_id uuid NOT NULL,
    machine text CHECK (machine IS NULL OR octet_length(machine) BETWEEN 1 AND 256),
    working_directory text CHECK (octet_length(working_directory) BETWEEN 1 AND 4096),
    image text,
    snapshot text,
    environment jsonb NOT NULL,
    state text NOT NULL CHECK (state IN ('creating', 'ready')),
    provisioning_claimed_at timestamptz,
    provisioning_token uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    delete_requested_at timestamptz,
    cleanup_error text,
    retry_count integer NOT NULL DEFAULT 0 CHECK (retry_count >= 0),
    next_attempt_at timestamptz,
    claimed_at timestamptz,
    claim_token uuid,
    deleted_at timestamptz,
    UNIQUE (provider, native_id),
    CHECK (
        (state = 'creating' AND native_id IS NULL AND working_directory IS NULL)
        OR (state = 'ready' AND native_id IS NOT NULL AND working_directory IS NOT NULL)
    )
);

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_remote_sandboxes_active_run
    ON public.scarlett_remote_sandboxes (org_id, project_id, run_id)
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS scarlett_remote_sandboxes_run
    ON public.scarlett_remote_sandboxes (org_id, project_id, run_id)
    WHERE deleted_at IS NULL AND delete_requested_at IS NULL AND state = 'ready';

CREATE INDEX IF NOT EXISTS scarlett_remote_sandboxes_cleanup
    ON public.scarlett_remote_sandboxes (next_attempt_at, created_at)
    WHERE deleted_at IS NULL AND delete_requested_at IS NOT NULL;
