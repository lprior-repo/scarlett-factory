CREATE TABLE IF NOT EXISTS public.factory_experiments (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id text NOT NULL,
    project_id text NOT NULL,
    started_by text NOT NULL,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    lane text NOT NULL CHECK (length(lane) BETWEEN 1 AND 128),
    station text NOT NULL CHECK (station IN ('gate', 'merge', 'outcome')),
    previous_capacity smallint CHECK (previous_capacity BETWEEN 1 AND 100),
    trial_capacity smallint NOT NULL CHECK (trial_capacity BETWEEN 1 AND 100),
    finished_by text,
    finished_at timestamptz,
    resolution text CHECK (resolution IN ('kept', 'rolled_back')),
    CHECK ((resolution IS NULL AND finished_by IS NULL AND finished_at IS NULL)
        OR (resolution IS NOT NULL AND finished_by IS NOT NULL AND finished_at IS NOT NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS one_active_factory_experiment
    ON public.factory_experiments (org_id, project_id) WHERE resolution IS NULL;
