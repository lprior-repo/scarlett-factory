ALTER TABLE public.scarlett_post_merge_checks DROP CONSTRAINT IF EXISTS scarlett_post_merge_checks_status_check;
ALTER TABLE public.scarlett_post_merge_checks ADD CONSTRAINT scarlett_post_merge_checks_status_check CHECK (status IN ('pending','running','passed','failed','skipped'));
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS lease_token uuid;
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS available_at timestamptz NOT NULL DEFAULT now();
CREATE INDEX IF NOT EXISTS post_merge_check_ready ON public.scarlett_post_merge_checks (available_at, created_at, id) WHERE status IN ('pending','running');
CREATE TABLE IF NOT EXISTS public.factory_goal_failure_work (
    org_id text NOT NULL,
    project_id text NOT NULL,
    result_key text NOT NULL,
    work_item_id uuid NOT NULL,
    PRIMARY KEY (org_id,project_id,result_key)
);
CREATE TABLE IF NOT EXISTS public.factory_monthly_routing (
    org_id text NOT NULL,
    project_id text NOT NULL,
    task_type text NOT NULL,
    repo_area text NOT NULL,
    difficulty text NOT NULL,
    month_end timestamptz NOT NULL,
    starting_tier text NOT NULL CHECK (starting_tier IN ('cheap','mid','smart')),
    outcome_cost double precision NOT NULL,
    PRIMARY KEY (org_id,project_id,task_type,repo_area,difficulty,month_end)
);
ALTER TABLE IF EXISTS public.factory_work_item_landings ADD COLUMN IF NOT EXISTS difficulty text;
ALTER TABLE IF EXISTS public.factory_work_item_landings ADD COLUMN IF NOT EXISTS task_type text;
ALTER TABLE IF EXISTS public.factory_work_item_landings ADD COLUMN IF NOT EXISTS repo_area text;
ALTER TABLE IF EXISTS public.factory_work_item_landings ADD COLUMN IF NOT EXISTS starting_tier text;
