CREATE TABLE IF NOT EXISTS public.factory_scheduler_measurements (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    measurement_id uuid NOT NULL,
    worker_id text,
    transition text NOT NULL CHECK (length(transition) BETWEEN 1 AND 128),
    workload text NOT NULL CHECK (length(workload) BETWEEN 1 AND 256),
    cpu_capacity_milli integer CHECK (cpu_capacity_milli IS NULL OR cpu_capacity_milli >= 0),
    memory_capacity_bytes bigint CHECK (memory_capacity_bytes IS NULL OR memory_capacity_bytes >= 0),
    storage_capacity_bytes bigint CHECK (storage_capacity_bytes IS NULL OR storage_capacity_bytes >= 0),
    network_capacity_bits bigint CHECK (network_capacity_bits IS NULL OR network_capacity_bits >= 0),
    gpu_capacity_milli integer CHECK (gpu_capacity_milli IS NULL OR gpu_capacity_milli >= 0),
    cycles bigint CHECK (cycles IS NULL OR cycles >= 0),
    instructions bigint CHECK (instructions IS NULL OR instructions >= 0),
    cache_misses bigint CHECK (cache_misses IS NULL OR cache_misses >= 0),
    allocations bigint CHECK (allocations IS NULL OR allocations >= 0),
    bytes_copied bigint CHECK (bytes_copied IS NULL OR bytes_copied >= 0),
    flush_latency_ms bigint CHECK (flush_latency_ms IS NULL OR flush_latency_ms >= 0),
    elapsed_ms bigint NOT NULL CHECK (elapsed_ms >= 0),
    assumptions jsonb NOT NULL CHECK (jsonb_typeof(assumptions) = 'object' AND octet_length(assumptions::text) <= 16384),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, factory_project_id, measurement_id)
);
CREATE INDEX IF NOT EXISTS factory_scheduler_measurements_recent
    ON public.factory_scheduler_measurements (org_id, factory_project_id, transition, recorded_at DESC);
