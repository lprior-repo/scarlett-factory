CREATE TABLE IF NOT EXISTS public.factory_publication_receipts (
    run_id text NOT NULL,
    pending_start_id uuid NOT NULL,
    binding_id text NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    lease_owner text NOT NULL,
    attempt integer NOT NULL CHECK (attempt > 0),
    claim_generation bigint NOT NULL CHECK (claim_generation > 0),
    repository_id text,
    remote text NOT NULL,
    target text NOT NULL,
    revision text NOT NULL CHECK (revision ~ '^[0-9a-f]{40}$'),
    tree text NOT NULL CHECK (tree ~ '^[0-9a-f]{40}$'),
    protected_effect_id text,
    parent text NOT NULL CHECK (parent ~ '^[0-9a-f]{40}$'),
    objects bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (run_id)
);

ALTER TABLE public.factory_publication_receipts
    ADD COLUMN IF NOT EXISTS protected_effect_id text;

ALTER TABLE public.factory_publication_receipts
    ADD COLUMN IF NOT EXISTS parent text;

ALTER TABLE public.factory_publication_receipts
    ADD COLUMN IF NOT EXISTS objects bytea;
