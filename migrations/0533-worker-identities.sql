CREATE TABLE IF NOT EXISTS scarlett_worker_identities (
    project_id text NOT NULL,
    worker_id text NOT NULL,
    public_key bytea NOT NULL,
    registered_at_ms bigint NOT NULL,
    revoked_at_ms bigint,
    PRIMARY KEY (project_id, worker_id),
    CONSTRAINT scarlett_worker_identities_key_length CHECK (octet_length(public_key) = 32),
    CONSTRAINT scarlett_worker_identities_revocation_order CHECK (revoked_at_ms IS NULL OR revoked_at_ms >= registered_at_ms)
);

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_worker_identities_active_key
    ON scarlett_worker_identities (project_id, public_key)
    WHERE revoked_at_ms IS NULL;
