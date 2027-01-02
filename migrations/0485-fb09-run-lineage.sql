CREATE TABLE IF NOT EXISTS public.scarlett_api_run_lineage (
    org_id text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    repository text NOT NULL CHECK (octet_length(repository) > 0),
    base_branch text NOT NULL CHECK (octet_length(base_branch) > 0),
    base_commit text NOT NULL CHECK (octet_length(base_commit) BETWEEN 4 AND 128),
    run_branch text NOT NULL CHECK (octet_length(run_branch) > 0),
    PRIMARY KEY (org_id, project_id, run_id),
    CONSTRAINT scarlett_api_run_lineage_run_fk
        FOREIGN KEY (org_id, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS scarlett_api_run_lineage_run
    ON public.scarlett_api_run_lineage (run_id);
