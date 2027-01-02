ALTER TABLE IF EXISTS public.factory_deferred_decisions
    ADD COLUMN IF NOT EXISTS plan_revision text;

CREATE TABLE IF NOT EXISTS public.factory_work_plan_admissions (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    plan_revision text NOT NULL,
    admitted_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, factory_project_id, work_item_id)
);
