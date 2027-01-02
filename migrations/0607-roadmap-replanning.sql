CREATE TABLE IF NOT EXISTS public.factory_roadmap_replans (
    id bigserial PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    reason text NOT NULL CHECK (reason IN ('key_result_changed','bet_refuted','cycle_started')),
    source_key text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (org_id, factory_project_id, reason, source_key)
);
CREATE TABLE IF NOT EXISTS public.factory_roadmap_observations (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    objective_id text NOT NULL,
    key_result_id text NOT NULL,
    observed_state text NOT NULL,
    cycle_start date NOT NULL,
    last_refutation bigint NOT NULL,
    generation bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, factory_project_id, objective_id, key_result_id)
);
