ALTER TABLE public.scarlett_api_runs
    ADD COLUMN IF NOT EXISTS retried_from uuid,
    ADD COLUMN IF NOT EXISTS superseded_by uuid;

DO $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'scarlett_api_runs_retried_from_fk'
          AND conrelid = 'public.scarlett_api_runs'::regclass
          AND pg_get_constraintdef(oid) NOT LIKE 'FOREIGN KEY (retried_from)%'
    ) THEN
        ALTER TABLE public.scarlett_api_runs
            DROP CONSTRAINT scarlett_api_runs_retried_from_fk;
    END IF;
    IF EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'scarlett_api_runs_superseded_by_fk'
          AND conrelid = 'public.scarlett_api_runs'::regclass
          AND pg_get_constraintdef(oid) NOT LIKE 'FOREIGN KEY (superseded_by)%'
    ) THEN
        ALTER TABLE public.scarlett_api_runs
            DROP CONSTRAINT scarlett_api_runs_superseded_by_fk;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'scarlett_api_runs_retried_from_fk'
          AND conrelid = 'public.scarlett_api_runs'::regclass
    ) THEN
        ALTER TABLE public.scarlett_api_runs
            ADD CONSTRAINT scarlett_api_runs_retried_from_fk
            FOREIGN KEY (retried_from)
            REFERENCES public.scarlett_api_runs (run_id)
            ON DELETE SET NULL;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'scarlett_api_runs_superseded_by_fk'
          AND conrelid = 'public.scarlett_api_runs'::regclass
    ) THEN
        ALTER TABLE public.scarlett_api_runs
            ADD CONSTRAINT scarlett_api_runs_superseded_by_fk
            FOREIGN KEY (superseded_by)
            REFERENCES public.scarlett_api_runs (run_id)
            ON DELETE SET NULL;
    END IF;
END
$$;

DROP INDEX IF EXISTS scarlett_api_runs_retried_from;
CREATE INDEX IF NOT EXISTS scarlett_api_runs_retried_from
    ON public.scarlett_api_runs (retried_from)
    WHERE retried_from IS NOT NULL;
CREATE INDEX IF NOT EXISTS scarlett_api_runs_superseded_by
    ON public.scarlett_api_runs (superseded_by)
    WHERE superseded_by IS NOT NULL;
