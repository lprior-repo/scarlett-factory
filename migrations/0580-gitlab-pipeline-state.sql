CREATE TABLE IF NOT EXISTS scarlett_gitlab_action_receipts (
    scope jsonb NOT NULL,
    request_key uuid NOT NULL,
    fingerprint text NOT NULL,
    outcome jsonb,
    PRIMARY KEY (scope, request_key)
);

CREATE TABLE IF NOT EXISTS scarlett_gitlab_pipeline_deliveries (
    org_id text NOT NULL,
    project_id text NOT NULL,
    host text NOT NULL,
    repository_id bigint NOT NULL,
    delivery_id text NOT NULL,
    PRIMARY KEY (org_id, project_id, host, repository_id, delivery_id)
);

CREATE TABLE IF NOT EXISTS scarlett_gitlab_pipeline_states (
    org_id text NOT NULL,
    project_id text NOT NULL,
    host text NOT NULL,
    repository_id bigint NOT NULL,
    pipeline_id bigint NOT NULL,
    revision_at timestamptz,
    status text NOT NULL,
    head text NOT NULL,
    ref text NOT NULL,
    PRIMARY KEY (org_id, project_id, host, repository_id, pipeline_id)
);
