CREATE TABLE IF NOT EXISTS public.scarlett_api_run_stage_checkpoints (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    execution integer NOT NULL,
    firing bigint NOT NULL,
    attempt integer NOT NULL,
    checkpoint_sha text NOT NULL,
    branch text NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, run_id, execution, firing, attempt),
    CONSTRAINT scarlett_api_run_stage_checkpoints_run_fk
        FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE,
    CHECK (octet_length(checkpoint_sha) BETWEEN 4 AND 128),
    CHECK (octet_length(branch) BETWEEN 1 AND 256)
);
