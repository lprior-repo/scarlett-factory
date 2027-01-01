CREATE TABLE IF NOT EXISTS public.scarlett_api_credentials (
    id text PRIMARY KEY CHECK (id ~ '^[0-9a-f]{32}$'),
    kind text NOT NULL CHECK (kind IN ('token', 'session', 'worker')),
    secret_hash bytea NOT NULL CHECK (octet_length(secret_hash) = 32),
    org text NOT NULL CHECK (octet_length(org) > 0 AND octet_length(org) <= 256),
    user_id text NOT NULL CHECK (octet_length(user_id) > 0 AND octet_length(user_id) <= 256),
    label text NOT NULL DEFAULT '' CHECK (octet_length(label) <= 256),
    projects text[] NOT NULL DEFAULT '{}' CHECK (cardinality(projects) <= 256),
    default_project text,
    scopes text[] NOT NULL DEFAULT '{}' CHECK (cardinality(scopes) <= 256),
    admin boolean NOT NULL DEFAULT false,
    run_id text CHECK (run_id IS NULL OR (octet_length(run_id) > 0 AND octet_length(run_id) <= 128)),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz,
    revoked_at timestamptz,
    CHECK ((kind = 'worker') = (run_id IS NOT NULL)),
    CHECK (default_project IS NULL OR default_project = ANY (projects))
);

CREATE INDEX IF NOT EXISTS scarlett_api_credentials_org
    ON public.scarlett_api_credentials (org, created_at, id);
