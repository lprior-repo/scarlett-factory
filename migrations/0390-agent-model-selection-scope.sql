DO $$
DECLARE
    primary_key TEXT;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtext('scarlett-agent-model-selection-scope'));

    CREATE TABLE IF NOT EXISTS public.scarlett_agent_model_selections (
        agent_id text NOT NULL,
        version_id text,
        model text,
        model_list jsonb,
        updated_at timestamp with time zone NOT NULL,
        org_id text,
        project_id uuid
    );

    IF NOT EXISTS (
        SELECT 1 FROM pg_catalog.pg_attribute
        WHERE attrelid = 'public.scarlett_agent_model_selections'::regclass
            AND attname = 'project_id' AND NOT attisdropped
    ) THEN
        ALTER TABLE public.scarlett_agent_model_selections
            ADD COLUMN IF NOT EXISTS org_id text,
            ADD COLUMN IF NOT EXISTS project_id uuid;
    END IF;

    IF to_regclass('public.scarlett_agent_model_selections_scope_key') IS NULL THEN
        CREATE UNIQUE INDEX scarlett_agent_model_selections_scope_key
            ON public.scarlett_agent_model_selections (org_id, project_id, agent_id) NULLS NOT DISTINCT;
    END IF;

    SELECT conname INTO primary_key FROM pg_catalog.pg_constraint
    WHERE conrelid = 'public.scarlett_agent_model_selections'::regclass AND contype = 'p';
    IF primary_key IS NOT NULL THEN
        EXECUTE format('ALTER TABLE public.scarlett_agent_model_selections DROP CONSTRAINT %I', primary_key);
    END IF;
END $$;
