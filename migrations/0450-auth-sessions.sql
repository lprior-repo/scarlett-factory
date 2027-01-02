CREATE TABLE IF NOT EXISTS scarlett_auth_sessions (
    id uuid PRIMARY KEY,
    token_hash bytea NOT NULL UNIQUE,
    issuer text NOT NULL,
    subject text NOT NULL,
    login text NOT NULL,
    provider text NOT NULL,
    user_agent text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    last_seen_at timestamp with time zone NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    revoked_at timestamp with time zone
);

CREATE INDEX IF NOT EXISTS scarlett_auth_sessions_owner_idx
    ON scarlett_auth_sessions (issuer, subject, expires_at, id);
