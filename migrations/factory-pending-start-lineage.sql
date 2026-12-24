ALTER TABLE public.factory_pending_starts
    ADD COLUMN IF NOT EXISTS work_item_generation bigint,
    ADD COLUMN IF NOT EXISTS observed_parent text,
    ADD COLUMN IF NOT EXISTS attempt_ordinal bigint;


DO $$ BEGIN
    ALTER TABLE public.factory_pending_starts
        ADD CONSTRAINT factory_pending_starts_lineage_valid
        CHECK ((
            (work_item_generation IS NULL AND observed_parent IS NULL AND attempt_ordinal IS NULL)
            OR (work_item_generation = 1 AND observed_parent IS NULL AND attempt_ordinal IS NULL)
            OR (work_item_generation IS NOT NULL AND work_item_generation > 0
                AND attempt_ordinal IS NOT NULL AND attempt_ordinal > 0
                AND observed_parent IS NOT NULL
                AND observed_parent ~ '^([0-9A-Fa-f]{40}|[0-9A-Fa-f]{64})$')
        ) IS TRUE);
EXCEPTION WHEN duplicate_object THEN NULL;
END $$;
