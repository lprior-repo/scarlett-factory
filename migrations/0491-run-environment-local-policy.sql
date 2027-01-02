DO $$
BEGIN
    IF to_regclass('public.scarlett_api_environments') IS NOT NULL THEN
        ALTER TABLE public.scarlett_api_environments
            ADD COLUMN IF NOT EXISTS allow_local boolean NOT NULL DEFAULT false;
    END IF;
    IF to_regclass('public.scarlett_environment_revisions') IS NOT NULL THEN
        ALTER TABLE public.scarlett_environment_revisions
            ADD COLUMN IF NOT EXISTS allow_local boolean NOT NULL DEFAULT false;
    END IF;
END
$$;
