CREATE TABLE IF NOT EXISTS public.scarlett_api_run_lineage (
    org_id text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    repository text NOT NULL,
    base_branch text NOT NULL,
    base_commit text NOT NULL,
    run_branch text NOT NULL,
    final_sha text,
    final_diff_hash text,
    final_state text,
    final_truncated boolean NOT NULL DEFAULT false,
    concluded_at timestamptz,
    PRIMARY KEY (org_id, project_id, run_id)
);

CREATE INDEX IF NOT EXISTS scarlett_api_run_lineage_run
    ON public.scarlett_api_run_lineage (run_id);
