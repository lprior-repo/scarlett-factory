CREATE TABLE IF NOT EXISTS public.factory_publication_receipts (
    run_id text NOT NULL,
    pending_start_id uuid NOT NULL,
    binding_id text NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    lease_owner text NOT NULL,
    attempt integer NOT NULL CONSTRAINT factory_publication_receipts_attempt_positive
        CHECK (attempt > 0),
    claim_generation bigint NOT NULL CONSTRAINT factory_publication_receipts_generation_positive
        CHECK (claim_generation > 0),
    repository_id text,
    remote text NOT NULL,
    target text NOT NULL,
    revision text NOT NULL CONSTRAINT factory_publication_receipts_revision_format
        CHECK (revision ~ '^[0-9a-f]{40}$'),
    tree text NOT NULL CONSTRAINT factory_publication_receipts_tree_format
        CHECK (tree ~ '^[0-9a-f]{40}$'),
    protected_effect_id text,
    parent text CONSTRAINT factory_publication_receipts_parent_format
        CHECK (parent IS NULL OR parent ~ '^[0-9a-f]{40}$'),
    objects bytea CONSTRAINT factory_publication_receipts_objects_size
        CHECK (octet_length(objects) <= 67108864),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (run_id)
);

ALTER TABLE public.factory_publication_receipts
    ADD COLUMN IF NOT EXISTS protected_effect_id text;

ALTER TABLE public.factory_publication_receipts
    ADD COLUMN IF NOT EXISTS parent text;

ALTER TABLE public.factory_publication_receipts
    ADD COLUMN IF NOT EXISTS objects bytea;

ALTER TABLE public.factory_publication_receipts ALTER COLUMN parent DROP NOT NULL;

ALTER TABLE public.factory_publication_receipts ALTER COLUMN objects DROP NOT NULL;

DO $$
DECLARE
    legacy record;
BEGIN
    FOR legacy IN
        SELECT conname FROM pg_constraint
        WHERE conrelid = 'public.factory_publication_receipts'::regclass
          AND contype = 'c'
          AND conname IN (
              'factory_publication_receipts_attempt_check',
              'factory_publication_receipts_claim_generation_check',
              'factory_publication_receipts_revision_check',
              'factory_publication_receipts_tree_check',
              'factory_publication_receipts_parent_check',
              'factory_publication_receipts_objects_check'
          )
    LOOP
        EXECUTE format(
            'ALTER TABLE public.factory_publication_receipts DROP CONSTRAINT %I',
            legacy.conname
        );
    END LOOP;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.factory_publication_receipts'::regclass
          AND conname = 'factory_publication_receipts_parent_format'
    ) THEN
        ALTER TABLE public.factory_publication_receipts
            ADD CONSTRAINT factory_publication_receipts_parent_format
            CHECK (parent IS NULL OR parent ~ '^[0-9a-f]{40}$');
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.factory_publication_receipts'::regclass
          AND conname = 'factory_publication_receipts_objects_size'
    ) THEN
        ALTER TABLE public.factory_publication_receipts
            ADD CONSTRAINT factory_publication_receipts_objects_size
            CHECK (octet_length(objects) <= 67108864);
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.factory_publication_receipts'::regclass
          AND conname = 'factory_publication_receipts_attempt_positive'
    ) THEN
        ALTER TABLE public.factory_publication_receipts
            ADD CONSTRAINT factory_publication_receipts_attempt_positive CHECK (attempt > 0);
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.factory_publication_receipts'::regclass
          AND conname = 'factory_publication_receipts_generation_positive'
    ) THEN
        ALTER TABLE public.factory_publication_receipts
            ADD CONSTRAINT factory_publication_receipts_generation_positive
            CHECK (claim_generation > 0);
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.factory_publication_receipts'::regclass
          AND conname = 'factory_publication_receipts_revision_format'
    ) THEN
        ALTER TABLE public.factory_publication_receipts
            ADD CONSTRAINT factory_publication_receipts_revision_format
            CHECK (revision ~ '^[0-9a-f]{40}$');
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.factory_publication_receipts'::regclass
          AND conname = 'factory_publication_receipts_tree_format'
    ) THEN
        ALTER TABLE public.factory_publication_receipts
            ADD CONSTRAINT factory_publication_receipts_tree_format
            CHECK (tree ~ '^[0-9a-f]{40}$');
    END IF;
END;
$$;
