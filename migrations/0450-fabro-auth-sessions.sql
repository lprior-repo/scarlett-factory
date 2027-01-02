CREATE TABLE IF NOT EXISTS fabro_auth_sessions (
    id uuid PRIMARY KEY,
    token_hash bytea NOT NULL,
    issuer text NOT NULL,
    subject text NOT NULL,
    login text NOT NULL,
    provider text NOT NULL,
    user_agent text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    last_seen_at timestamp with time zone NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    revoked_at timestamp with time zone,
    UNIQUE (token_hash, user_agent)
);

CREATE INDEX IF NOT EXISTS fabro_auth_sessions_owner_idx
    ON public.fabro_auth_sessions (issuer, subject, expires_at, id);
