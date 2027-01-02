CREATE TABLE IF NOT EXISTS scarlett_api_credentials (
    id uuid PRIMARY KEY,
    token_hash bytea NOT NULL UNIQUE,
    kind text NOT NULL CHECK (kind IN ('session', 'token', 'worker')),
    org_id text NOT NULL,
    user_id text NOT NULL,
    project_ids uuid[] NOT NULL,
    default_project_id uuid,
    run_id uuid,
    expires_at timestamp with time zone NOT NULL,
    revoked_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    CHECK (kind <> 'worker' OR run_id IS NOT NULL),
    CHECK (kind = 'worker' OR run_id IS NULL)
);

CREATE INDEX IF NOT EXISTS scarlett_api_credentials_org_user_idx
    ON scarlett_api_credentials (org_id, user_id, created_at, id);

CREATE INDEX IF NOT EXISTS scarlett_api_credentials_active_idx
    ON scarlett_api_credentials (org_id, expires_at)
    WHERE revoked_at IS NULL;
