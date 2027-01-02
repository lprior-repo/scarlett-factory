CREATE TABLE IF NOT EXISTS public.factory_scheduler_decisions (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    decision_id uuid NOT NULL,
    work_item_id text NOT NULL,
    worker_id text,
    grant_id uuid,
    first_seen_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    inputs jsonb NOT NULL CHECK (octet_length(inputs::text) <= 65536),
    feasible boolean NOT NULL,
    reason text NOT NULL CHECK (length(reason) BETWEEN 1 AND 512),
    rank integer CHECK (rank IS NULL OR rank >= 0),
    expected_cost_microusd bigint CHECK (expected_cost_microusd IS NULL OR expected_cost_microusd >= 0),
    expected_duration_ms bigint CHECK (expected_duration_ms IS NULL OR expected_duration_ms >= 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, factory_project_id, decision_id),
    UNIQUE (org_id, factory_project_id, work_item_id)
);
CREATE INDEX IF NOT EXISTS factory_scheduler_decisions_work
    ON public.factory_scheduler_decisions (org_id, factory_project_id, work_item_id, created_at DESC);
