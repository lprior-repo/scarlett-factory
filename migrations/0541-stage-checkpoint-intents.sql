CREATE TABLE IF NOT EXISTS public.scarlett_stage_checkpoint_intents (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    execution integer NOT NULL,
    firing bigint NOT NULL,
    attempt integer NOT NULL,
    parent_sha text,
    checkpoint_sha text,
    branch text,
    outcome text NOT NULL,
    PRIMARY KEY (org, project_id, run_id, execution, firing, attempt),
    FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE
);
