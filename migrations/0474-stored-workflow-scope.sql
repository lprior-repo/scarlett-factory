DO $$
DECLARE
    primary_key TEXT;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtext('scarlett-stored-workflow-scope'));

    IF to_regclass('public.scarlett_workflow_definitions') IS NULL THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_catalog.pg_attribute
        WHERE attrelid = to_regclass('public.scarlett_workflow_definitions')
            AND attname = 'project_id' AND NOT attisdropped
    ) THEN
        ALTER TABLE public.scarlett_workflow_definitions
            ADD COLUMN IF NOT EXISTS org_id TEXT,
            ADD COLUMN IF NOT EXISTS project_id UUID;
    END IF;

    IF to_regclass('public.scarlett_workflow_definitions_scope_key') IS NULL THEN
        CREATE UNIQUE INDEX scarlett_workflow_definitions_scope_key
            ON public.scarlett_workflow_definitions (org_id, project_id, id) NULLS NOT DISTINCT;
    END IF;

    SELECT conname INTO primary_key FROM pg_catalog.pg_constraint
    WHERE conrelid = to_regclass('public.scarlett_workflow_definitions') AND contype = 'p';
    IF primary_key IS NOT NULL THEN
        EXECUTE format('ALTER TABLE public.scarlett_workflow_definitions DROP CONSTRAINT %I', primary_key);
    END IF;
END $$;
