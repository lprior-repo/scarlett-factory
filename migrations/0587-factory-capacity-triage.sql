CREATE TABLE IF NOT EXISTS public.factory_capacity_triage (
    org_id text NOT NULL,
    project_id text NOT NULL,
    lane text NOT NULL,
    station text NOT NULL,
    board_item_id uuid NOT NULL,
    PRIMARY KEY (org_id, project_id, lane, station)
);
CREATE INDEX IF NOT EXISTS factory_experiments_capacity_history
    ON public.factory_experiments (org_id, project_id, lane, station, started_at DESC, id DESC);
