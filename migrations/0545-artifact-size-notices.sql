CREATE TABLE IF NOT EXISTS public.scarlett_artifact_size_notices (
    run_id uuid NOT NULL REFERENCES flow.run(run_id) ON DELETE CASCADE,
    path text NOT NULL CHECK (octet_length(path) BETWEEN 1 AND 1024),
    size_bytes bigint NOT NULL CHECK (size_bytes >= 0),
    limit_bytes bigint NOT NULL CHECK (limit_bytes >= 0),
    stream_seq bigint NOT NULL CHECK (stream_seq > 0),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (run_id, path, size_bytes, limit_bytes),
    UNIQUE (run_id, stream_seq)
);
