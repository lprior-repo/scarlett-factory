CREATE TABLE IF NOT EXISTS public.factory_improvement_capacity_interruptions (
    org_id text NOT NULL, project_id text NOT NULL, id uuid NOT NULL,
    share double precision NOT NULL CHECK (share BETWEEN 0.15 AND 0.20), reason text NOT NULL CHECK (length(reason) BETWEEN 1 AND 1024),
    interrupted_at timestamptz NOT NULL DEFAULT clock_timestamp(), restored_at timestamptz, interrupted_by text NOT NULL, restored_by text,
    PRIMARY KEY (org_id,project_id,id), CHECK (restored_at IS NULL OR restored_at >= interrupted_at)
);
CREATE INDEX IF NOT EXISTS factory_improvement_capacity_interruptions_open ON public.factory_improvement_capacity_interruptions(org_id,project_id) WHERE restored_at IS NULL;
