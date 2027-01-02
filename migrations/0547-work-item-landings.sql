CREATE TABLE IF NOT EXISTS public.factory_work_item_landings (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    run_id uuid NOT NULL,
    merge_commit_sha text NOT NULL,
    landing_tier text,
    attempts bigint NOT NULL CHECK (attempts >= 0),
    cost_usd numeric(20,6),
    costs_complete boolean NOT NULL,
    landed_at timestamptz NOT NULL,
    PRIMARY KEY (org_id, factory_project_id, work_item_id, run_id)
);
