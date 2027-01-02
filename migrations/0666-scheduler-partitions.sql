CREATE TABLE IF NOT EXISTS public.factory_scheduler_partitions (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    owner_id text NOT NULL CHECK (length(owner_id) BETWEEN 1 AND 512),
    depends_on text[] NOT NULL CHECK (cardinality(depends_on) <= 64),
    editable_paths text[] NOT NULL CHECK (cardinality(editable_paths) <= 8192),
    effects text[] NOT NULL CHECK (cardinality(effects) <= 16),
    repo_id text NOT NULL,
    conflicts integer NOT NULL DEFAULT 0,
    blocked_since timestamptz,
    blocked_ms bigint NOT NULL DEFAULT 0,
    conflict_weight integer NOT NULL CHECK (conflict_weight >= 0),
    invalidation_weight integer NOT NULL CHECK (invalidation_weight >= 0),
    critical_path_weight integer NOT NULL CHECK (critical_path_weight >= 0),
    handoff_cost integer NOT NULL CHECK (handoff_cost >= 0),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, factory_project_id, work_item_id)
);
CREATE INDEX IF NOT EXISTS factory_scheduler_partitions_owner
    ON public.factory_scheduler_partitions (org_id, factory_project_id, owner_id, work_item_id);
