ALTER TABLE IF EXISTS public.scarlett_api_run_pull_request_merges ADD COLUMN IF NOT EXISTS merge_commit_sha text;

CREATE TABLE IF NOT EXISTS public.scarlett_post_merge_checks (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    org_id text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    work_item_id text,
    objective_id text,
    key_result_id text,
    predecessor_check_id uuid,
    measurement double precision,
    merge_commit_sha text NOT NULL,
    check_kind text NOT NULL CHECK (check_kind IN ('specification', 'mutation', 'benchmark')),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'running', 'passed', 'failed')),
    result jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, run_id, merge_commit_sha, check_kind)
);

ALTER TABLE IF EXISTS public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS id uuid NOT NULL DEFAULT gen_random_uuid();
CREATE UNIQUE INDEX IF NOT EXISTS scarlett_post_merge_checks_id ON public.scarlett_post_merge_checks (id);
ALTER TABLE IF EXISTS public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS work_item_id text;
ALTER TABLE IF EXISTS public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS objective_id text;
ALTER TABLE IF EXISTS public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS key_result_id text;
ALTER TABLE IF EXISTS public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS predecessor_check_id uuid;
ALTER TABLE IF EXISTS public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS measurement double precision;
