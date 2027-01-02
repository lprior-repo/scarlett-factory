CREATE TABLE IF NOT EXISTS flow.version_bundle (
    run_id uuid PRIMARY KEY REFERENCES flow.run ON DELETE CASCADE,
    project_id text NOT NULL
);

CREATE TABLE IF NOT EXISTS flow.version_dependency (
    run_id uuid NOT NULL REFERENCES flow.version_bundle ON DELETE CASCADE,
    parent_digest bytea NOT NULL REFERENCES flow.graph,
    name text NOT NULL CHECK (name <> '' AND octet_length(name) <= 240),
    child_digest bytea NOT NULL REFERENCES flow.graph,
    PRIMARY KEY (run_id, parent_digest, name)
);
