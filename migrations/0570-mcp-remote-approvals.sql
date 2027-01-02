CREATE TABLE IF NOT EXISTS scarlett_mcp_remote_approvals (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    project_id text NOT NULL,
    actor_id text NOT NULL,
    binding jsonb NOT NULL,
    expires_at timestamptz NOT NULL,
    consumed_at timestamptz
);

CREATE INDEX IF NOT EXISTS scarlett_mcp_remote_approvals_actor
    ON scarlett_mcp_remote_approvals (org_id, project_id, actor_id, expires_at);
