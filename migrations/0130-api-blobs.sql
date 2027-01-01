CREATE TABLE IF NOT EXISTS scarlett_api_blobs (
    hash CHAR(64) PRIMARY KEY,
    content BYTEA NOT NULL,
    size BIGINT NOT NULL CHECK (size >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (hash ~ '^[0-9a-f]{64}$'),
    CHECK (octet_length(content) = size)
);

CREATE TABLE IF NOT EXISTS scarlett_api_artifact_captures (
    run_id TEXT NOT NULL,
    hash CHAR(64) NOT NULL,
    content BYTEA NOT NULL,
    size BIGINT NOT NULL CHECK (size >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, hash),
    CHECK (hash ~ '^[0-9a-f]{64}$'),
    CHECK (octet_length(content) = size)
);

CREATE TABLE IF NOT EXISTS scarlett_api_artifact_entries (
    run_id TEXT NOT NULL,
    stage_id TEXT NOT NULL,
    retry BIGINT NOT NULL CHECK (retry >= 0),
    relative_path TEXT NOT NULL,
    hash CHAR(64) NOT NULL,
    size BIGINT NOT NULL CHECK (size >= 0),
    source TEXT NOT NULL CHECK (source IN ('blob', 'object')),
    PRIMARY KEY (run_id, stage_id, retry, relative_path),
    CHECK (hash ~ '^[0-9a-f]{64}$')
);

CREATE TABLE IF NOT EXISTS scarlett_api_artifact_objects (
    run_id TEXT NOT NULL,
    stage_id TEXT NOT NULL,
    retry BIGINT NOT NULL CHECK (retry >= 0),
    relative_path TEXT NOT NULL,
    content BYTEA NOT NULL,
    size BIGINT NOT NULL CHECK (size >= 0),
    PRIMARY KEY (run_id, stage_id, retry, relative_path),
    CHECK (octet_length(content) = size)
);
