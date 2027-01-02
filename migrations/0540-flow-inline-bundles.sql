CREATE TABLE IF NOT EXISTS flow.version_inline (
    run_id uuid NOT NULL REFERENCES flow.version_bundle ON DELETE CASCADE,
    parent_digest bytea NOT NULL REFERENCES flow.graph,
    source_digest bytea NOT NULL,
    child_digest bytea NOT NULL REFERENCES flow.graph,
    PRIMARY KEY (run_id, parent_digest, source_digest)
);
