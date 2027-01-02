ALTER TABLE IF EXISTS public.scarlett_api_run_pull_request_merges ADD COLUMN IF NOT EXISTS merge_commit_sha text;

CREATE TABLE IF NOT EXISTS public.scarlett_post_merge_checks (
    org_id text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    merge_commit_sha text NOT NULL,
    check_kind text NOT NULL CHECK (check_kind IN ('specification', 'mutation', 'benchmark')),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'running', 'passed', 'failed')),
    result jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, run_id, merge_commit_sha, check_kind)
);
