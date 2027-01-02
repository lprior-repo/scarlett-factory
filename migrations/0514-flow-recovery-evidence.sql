CREATE TABLE IF NOT EXISTS flow.recovery_evidence (
    project_id text NOT NULL,
    run_id uuid NOT NULL REFERENCES flow.run(run_id) ON DELETE CASCADE,
    identity jsonb NOT NULL,
    observation jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, run_id),
    CHECK (octet_length(identity::text) <= 262144),
    CHECK (octet_length(observation::text) <= 4194304)
);
