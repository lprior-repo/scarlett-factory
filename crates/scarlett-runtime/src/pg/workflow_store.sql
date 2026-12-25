-- Runs of workflow files. The bodies are json, not jsonb: a replay compares
-- records exactly, and jsonb reorders keys and rewrites numbers.
CREATE TABLE IF NOT EXISTS scarlett.workflow_run (
    run_id text PRIMARY KEY,
    owner_id text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS scarlett.workflow_event (
    run_id text NOT NULL REFERENCES scarlett.workflow_run(run_id) ON DELETE CASCADE,
    log text NOT NULL,
    seq bigint NOT NULL CHECK (seq >= 0),
    body json NOT NULL,
    PRIMARY KEY (run_id, log, seq)
);

CREATE TABLE IF NOT EXISTS scarlett.workflow_blob (
    run_id text NOT NULL REFERENCES scarlett.workflow_run(run_id) ON DELETE CASCADE,
    digest bytea NOT NULL CHECK (octet_length(digest) = 32),
    bytes bytea NOT NULL,
    PRIMARY KEY (run_id, digest)
);
