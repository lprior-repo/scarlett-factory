CREATE TABLE IF NOT EXISTS factory_gate_observations (
    org_id text NOT NULL,
    project_id text NOT NULL,
    task_id uuid NOT NULL,
    generation bigint NOT NULL CHECK (generation > 0),
    worker_id text NOT NULL,
    request_id uuid NOT NULL,
    repository text NOT NULL,
    package text NOT NULL,
    sensor text NOT NULL CHECK (length(sensor) BETWEEN 1 AND 512),
    clause text,
    passed boolean NOT NULL,
    level text CHECK (level IN ('tested','property_tested','fuzzed','model_checked','proven')),
    measured_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id,project_id,task_id,request_id,sensor),
    CHECK (passed OR level IS NULL)
);
CREATE INDEX IF NOT EXISTS factory_gate_observations_history ON factory_gate_observations
    (org_id,project_id,task_id,generation DESC,measured_at DESC);
CREATE INDEX IF NOT EXISTS factory_gate_observations_daily ON factory_gate_observations
    (org_id,project_id,measured_at DESC);
CREATE TABLE IF NOT EXISTS factory_promoted_cases (
    org_id text NOT NULL,
    project_id text NOT NULL,
    repository text NOT NULL,
    package text NOT NULL,
    clause text NOT NULL CHECK (clause ~ '^[a-zA-Z0-9_.-]{1,64}$'),
    case_digest text NOT NULL CHECK (case_digest ~ '^[a-f0-9]{64}$'),
    source text NOT NULL CHECK (octet_length(source) BETWEEN 1 AND 262144),
    task_id uuid NOT NULL,
    generation bigint NOT NULL,
    promoted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id,project_id,repository,package,case_digest)
);
CREATE INDEX IF NOT EXISTS factory_promoted_cases_feedback ON factory_promoted_cases
    (org_id,project_id,task_id,generation DESC);
