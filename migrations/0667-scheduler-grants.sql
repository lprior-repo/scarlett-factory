CREATE TABLE IF NOT EXISTS public.factory_scheduler_grants (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    grant_id uuid NOT NULL,
    work_item_id text NOT NULL,
    worker_id text NOT NULL,
    parent_revision text CHECK (parent_revision ~ '^([0-9a-fA-F]{40}|[0-9a-fA-F]{64})$'),
    pending_id uuid NOT NULL,
    claim_generation bigint NOT NULL CHECK (claim_generation > 0),
    phase text NOT NULL CHECK (phase IN ('idle','provider','approval','inference','compile','test','proof','publication')),
    phase_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    work_item_generation bigint NOT NULL CHECK (work_item_generation > 0),
    reservation_id text NOT NULL,
    reservation_generation bigint NOT NULL CHECK (reservation_generation > 0),
    reservation_owner text NOT NULL,
    builds integer NOT NULL CHECK (builds >= 0),
    gpu_slots integer NOT NULL CHECK (gpu_slots >= 0),
    memory_bytes bigint NOT NULL CHECK (memory_bytes >= 0),
    disk_bytes bigint NOT NULL CHECK (disk_bytes >= 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, factory_project_id, grant_id),
    FOREIGN KEY (org_id, factory_project_id, worker_id)
        REFERENCES public.factory_scheduler_workers (org_id, factory_project_id, worker_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_scheduler_grants_attempt
    ON public.factory_scheduler_grants (org_id, factory_project_id, reservation_id, reservation_generation);
CREATE INDEX IF NOT EXISTS factory_scheduler_grants_worker_state
    ON public.factory_scheduler_grants (org_id, factory_project_id, worker_id, created_at DESC);
