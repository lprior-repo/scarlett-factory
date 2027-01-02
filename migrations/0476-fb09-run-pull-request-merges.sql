CREATE TABLE IF NOT EXISTS public.scarlett_api_run_pull_request_merges (
    org_id text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    method text NOT NULL,
    status text NOT NULL,
    requested_at timestamptz NOT NULL,
    updated_at timestamptz NOT NULL,
    error text,
    PRIMARY KEY (org_id, project_id, run_id),
    CHECK (method IN ('merge', 'squash', 'rebase')),
    CHECK (status IN ('pending', 'merged', 'failed'))
);
