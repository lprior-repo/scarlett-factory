ALTER TABLE public.scarlett_api_runs
    ADD COLUMN IF NOT EXISTS retried_from uuid,
    ADD COLUMN IF NOT EXISTS superseded_by uuid;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'scarlett_api_runs_retried_from_fk'
          AND conrelid = 'public.scarlett_api_runs'::regclass
    ) THEN
        ALTER TABLE public.scarlett_api_runs
            ADD CONSTRAINT scarlett_api_runs_retried_from_fk
            FOREIGN KEY (org, project_id, retried_from)
            REFERENCES public.scarlett_api_runs (org, project_id, run_id)
            ON DELETE SET NULL;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'scarlett_api_runs_superseded_by_fk'
          AND conrelid = 'public.scarlett_api_runs'::regclass
    ) THEN
        ALTER TABLE public.scarlett_api_runs
            ADD CONSTRAINT scarlett_api_runs_superseded_by_fk
            FOREIGN KEY (org, project_id, superseded_by)
            REFERENCES public.scarlett_api_runs (org, project_id, run_id)
            ON DELETE SET NULL;
    END IF;
END
$$;

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_api_runs_retried_from
    ON public.scarlett_api_runs (org, project_id, retried_from)
    WHERE retried_from IS NOT NULL;
CREATE INDEX IF NOT EXISTS scarlett_api_runs_superseded_by
    ON public.scarlett_api_runs (org, project_id, superseded_by)
    WHERE superseded_by IS NOT NULL;
