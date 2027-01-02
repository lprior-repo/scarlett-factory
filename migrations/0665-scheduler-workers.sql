CREATE TABLE IF NOT EXISTS public.factory_scheduler_workers (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    worker_id text NOT NULL CHECK (length(worker_id) BETWEEN 1 AND 512),
    capabilities jsonb NOT NULL CHECK (jsonb_typeof(capabilities) = 'object' AND octet_length(capabilities::text) <= 65536),
    toolchains jsonb NOT NULL CHECK (jsonb_typeof(toolchains) = 'array' AND jsonb_array_length(toolchains) <= 64),
    cpu_cores integer NOT NULL CHECK (cpu_cores BETWEEN 1 AND 4096),
    memory_bytes bigint NOT NULL CHECK (memory_bytes >= 0),
    vram_bytes bigint CHECK (vram_bytes >= 0),
    disk_bytes bigint NOT NULL CHECK (disk_bytes >= 0),
    trust_scope text NOT NULL CHECK (length(trust_scope) BETWEEN 1 AND 256),
    price_microusd_per_second bigint CHECK (price_microusd_per_second >= 0),
    available boolean NOT NULL DEFAULT true,
    last_seen_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_assigned_at timestamptz,
    generation bigint NOT NULL DEFAULT 1 CHECK (generation > 0),
    PRIMARY KEY (org_id, factory_project_id, worker_id)
);
CREATE INDEX IF NOT EXISTS factory_scheduler_workers_ready
    ON public.factory_scheduler_workers (org_id, factory_project_id, available, last_assigned_at, worker_id);
