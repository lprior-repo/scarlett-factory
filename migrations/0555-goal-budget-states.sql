CREATE TABLE IF NOT EXISTS public.factory_goal_budget_states (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    goal_id text NOT NULL,
    status text NOT NULL CHECK (status IN ('needs_owner', 'active')),
    approval_id uuid NOT NULL,
    blocked_work_item_id text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, goal_id)
);
