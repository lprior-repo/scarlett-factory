CREATE TABLE IF NOT EXISTS public.scarlett_api_run_logs (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    chunk_seq bigint NOT NULL CHECK (chunk_seq > 0),
    at timestamptz NOT NULL DEFAULT now(),
    bytes bytea NOT NULL,
    dropped_bytes bigint NOT NULL DEFAULT 0 CHECK (dropped_bytes >= 0),
    truncated boolean NOT NULL DEFAULT false,
    PRIMARY KEY (org, project_id, run_id, chunk_seq),
    CONSTRAINT scarlett_api_run_logs_run_fk FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE,
    CHECK (octet_length(bytes) <= 1048576)
);

CREATE INDEX IF NOT EXISTS scarlett_api_run_logs_run
    ON public.scarlett_api_run_logs (org, project_id, run_id, chunk_seq);
