CREATE TABLE IF NOT EXISTS public.scarlett_remote_sandboxes (
    provider text NOT NULL CHECK (provider IN ('docker', 'daytona')),
    native_id text NOT NULL CHECK (octet_length(native_id) BETWEEN 1 AND 4096),
    org_id text NOT NULL CHECK (octet_length(org_id) BETWEEN 1 AND 256),
    project_id uuid NOT NULL,
    run_id uuid NOT NULL,
    working_directory text NOT NULL CHECK (octet_length(working_directory) BETWEEN 1 AND 4096),
    image text,
    snapshot text,
    created_at timestamptz NOT NULL DEFAULT now(),
    delete_requested_at timestamptz,
    cleanup_error text,
    retry_count integer NOT NULL DEFAULT 0 CHECK (retry_count >= 0),
    next_attempt_at timestamptz,
    claimed_at timestamptz,
    claim_token uuid,
    deleted_at timestamptz,
    PRIMARY KEY (provider, native_id)
);

CREATE INDEX IF NOT EXISTS scarlett_remote_sandboxes_run
    ON public.scarlett_remote_sandboxes (org_id, project_id, run_id)
    WHERE deleted_at IS NULL AND delete_requested_at IS NULL;

CREATE INDEX IF NOT EXISTS scarlett_remote_sandboxes_cleanup
    ON public.scarlett_remote_sandboxes (next_attempt_at, created_at)
    WHERE deleted_at IS NULL AND delete_requested_at IS NOT NULL;
