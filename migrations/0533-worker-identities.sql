CREATE TABLE IF NOT EXISTS public.scarlett_worker_identities (
    project_id text NOT NULL,
    worker_id text NOT NULL,
    public_key bytea NOT NULL,
    registered_at_ms bigint NOT NULL,
    revoked_at_ms bigint,
    enrollment_id uuid NOT NULL DEFAULT gen_random_uuid(),
    CONSTRAINT scarlett_worker_identities_key_length CHECK (octet_length(public_key) = 32),
    CONSTRAINT scarlett_worker_identities_revocation_order CHECK (revoked_at_ms IS NULL OR revoked_at_ms >= registered_at_ms)
);

ALTER TABLE public.scarlett_worker_identities
    ADD COLUMN IF NOT EXISTS enrollment_id uuid NOT NULL DEFAULT gen_random_uuid();

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_worker_identities_version
    ON public.scarlett_worker_identities (enrollment_id);

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_worker_identities_active_key
    ON public.scarlett_worker_identities (project_id, public_key)
    WHERE revoked_at_ms IS NULL;

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_worker_identities_active_worker
    ON public.scarlett_worker_identities (project_id, worker_id)
    WHERE revoked_at_ms IS NULL;

ALTER TABLE public.scarlett_worker_identities
    DROP CONSTRAINT IF EXISTS scarlett_worker_identities_pkey;
