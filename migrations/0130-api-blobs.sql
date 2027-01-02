CREATE TABLE IF NOT EXISTS public.scarlett_api_blobs (
    hash text PRIMARY KEY CHECK (hash ~ '^[0-9a-f]{64}$'),
    content bytea NOT NULL,
    size bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (octet_length(content) = size)
);

CREATE TABLE IF NOT EXISTS public.scarlett_api_blob_owners (
    run_id uuid NOT NULL,
    hash text NOT NULL REFERENCES public.scarlett_api_blobs (hash),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, hash)
);

CREATE INDEX IF NOT EXISTS scarlett_api_blob_owners_hash
    ON public.scarlett_api_blob_owners (hash);

CREATE TABLE IF NOT EXISTS public.scarlett_api_artifact_captures (
    run_id uuid NOT NULL,
    hash text NOT NULL CHECK (hash ~ '^[0-9a-f]{64}$'),
    content bytea NOT NULL,
    size bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, hash),
    CHECK (octet_length(content) = size)
);

CREATE TABLE IF NOT EXISTS public.scarlett_api_blob_captures (
    run_id uuid NOT NULL,
    stage_id text NOT NULL,
    retry bigint NOT NULL CHECK (retry >= 0),
    relative_path text NOT NULL,
    hash text NOT NULL CHECK (hash ~ '^[0-9a-f]{64}$'),
    size bigint NOT NULL CHECK (size >= 0),
    source text NOT NULL CHECK (source IN ('blob', 'object')),
    PRIMARY KEY (run_id, stage_id, retry, relative_path)
);

CREATE TABLE IF NOT EXISTS public.scarlett_api_artifact_objects (
    run_id uuid NOT NULL,
    stage_id text NOT NULL,
    retry bigint NOT NULL CHECK (retry >= 0),
    relative_path text NOT NULL,
    content bytea NOT NULL,
    size bigint NOT NULL,
    PRIMARY KEY (run_id, stage_id, retry, relative_path),
    CHECK (octet_length(content) = size)
);

CREATE TABLE IF NOT EXISTS public.scarlett_api_artifact_deleted_runs (
    run_id uuid PRIMARY KEY,
    deleted_at timestamptz NOT NULL DEFAULT now()
);
