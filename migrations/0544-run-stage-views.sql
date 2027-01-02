CREATE TABLE IF NOT EXISTS public.scarlett_run_stage_views (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    execution integer NOT NULL,
    next_seq bigint NOT NULL,
    stages jsonb NOT NULL,
    last_event_at timestamptz NOT NULL,
    PRIMARY KEY (org, project_id, run_id),
    FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE
);
