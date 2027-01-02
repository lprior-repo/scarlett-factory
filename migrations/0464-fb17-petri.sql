CREATE TABLE IF NOT EXISTS public.scarlett_run_record_leases (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    owner text,
    fencing bigint NOT NULL DEFAULT 0 CHECK (fencing >= 0),
    acquired_at_ms bigint,
    created_at_ms bigint NOT NULL,
    PRIMARY KEY (org, project_id, run_id),
    CONSTRAINT scarlett_run_record_leases_run_fk
        FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE,
    CHECK (octet_length(org) BETWEEN 1 AND 256),
    CHECK (octet_length(project_id) BETWEEN 1 AND 256),
    CHECK ((owner IS NULL) = (acquired_at_ms IS NULL))
);

CREATE TABLE IF NOT EXISTS public.scarlett_run_log_records (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    log text NOT NULL,
    seq bigint NOT NULL CHECK (seq >= 0),
    recorded_at bigint NOT NULL CHECK (recorded_at >= 0),
    record jsonb NOT NULL CHECK (jsonb_typeof(record) = 'object'),
    fencing bigint NOT NULL CHECK (fencing >= 0),
    PRIMARY KEY (org, project_id, run_id, log, seq),
    CONSTRAINT scarlett_run_log_records_lease_fk
        FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_run_record_leases (org, project_id, run_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS public.scarlett_run_platform_records (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    seq bigint NOT NULL CHECK (seq > 0),
    recorded_at bigint NOT NULL CHECK (recorded_at >= 0),
    kind text NOT NULL,
    record jsonb NOT NULL CHECK (jsonb_typeof(record) = 'object'),
    execution bigint CHECK (execution >= 0),
    firing bigint CHECK (firing >= 0),
    PRIMARY KEY (org, project_id, run_id, seq),
    CHECK ((execution IS NULL) = (firing IS NULL)),
    CONSTRAINT scarlett_run_platform_records_run_fk
        FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS scarlett_run_platform_records_kind
    ON public.scarlett_run_platform_records (org, project_id, run_id, kind, seq);

CREATE TABLE IF NOT EXISTS public.scarlett_run_record_blobs (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    hash text NOT NULL CHECK (hash ~ '^[0-9a-f]{64}$'),
    data bytea NOT NULL,
    created_at_ms bigint NOT NULL,
    PRIMARY KEY (org, project_id, run_id, hash),
    CONSTRAINT scarlett_run_record_blobs_lease_fk
        FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_run_record_leases (org, project_id, run_id) ON DELETE CASCADE
);
