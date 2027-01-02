CREATE TABLE IF NOT EXISTS public.scarlett_api_secrets (
    org_id text COLLATE "C" NOT NULL CHECK (length(org_id) BETWEEN 1 AND 256),
    project_id text COLLATE "C" NOT NULL CHECK (length(project_id) BETWEEN 1 AND 256),
    name text COLLATE "C" NOT NULL CHECK (length(name) > 0),
    secret_type text NOT NULL CHECK (secret_type IN ('token', 'oauth', 'file')),
    value_enc text NOT NULL,
    description text,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    created_at timestamp with time zone NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamp with time zone NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, project_id, name)
);
CREATE TABLE IF NOT EXISTS public.scarlett_api_variables (
    org_id text COLLATE "C" NOT NULL CHECK (length(org_id) BETWEEN 1 AND 256),
    project_id text COLLATE "C" NOT NULL CHECK (length(project_id) BETWEEN 1 AND 256),
    name text COLLATE "C" NOT NULL CHECK (name ~ '^[A-Za-z_][A-Za-z0-9_]*$'),
    value text NOT NULL,
    description text,
    created_at timestamp with time zone NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamp with time zone NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, project_id, name)
);
