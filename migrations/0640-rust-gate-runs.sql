CREATE TABLE IF NOT EXISTS factory_rust_gate_runs (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    task_id text NOT NULL,
    request_id text NOT NULL,
    generation bigint NOT NULL CHECK (generation > 0),
    tree text NOT NULL CHECK (length(tree) BETWEEN 7 AND 128),
    base text NOT NULL CHECK (length(base) BETWEEN 7 AND 128),
    artifact_id text NOT NULL CHECK (length(artifact_id) BETWEEN 16 AND 128),
    package text NOT NULL CHECK (length(package) BETWEEN 1 AND 128),
    policy text NOT NULL CHECK (length(policy) BETWEEN 1 AND 128),
    input_digest text CHECK (length(input_digest) = 64),
    toolchain text NOT NULL CHECK (length(toolchain) BETWEEN 1 AND 512),
    steps jsonb NOT NULL CHECK (jsonb_typeof(steps) = 'array' AND jsonb_array_length(steps) BETWEEN 1 AND 160),
    passed boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, factory_project_id, task_id, generation, request_id)
);
CREATE INDEX IF NOT EXISTS factory_rust_gate_runs_lookup ON factory_rust_gate_runs
    (org_id, factory_project_id, task_id, generation DESC, created_at DESC);
