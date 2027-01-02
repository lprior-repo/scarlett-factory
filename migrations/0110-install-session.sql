CREATE TABLE IF NOT EXISTS public.scarlett_install_session (
    org_id text NOT NULL,
    project_id text NOT NULL,
    id text NOT NULL,
    token_hash text NOT NULL,
    state jsonb NOT NULL DEFAULT '{}'::jsonb,
    secrets text,
    pending_github_app jsonb,
    finish_started_at timestamp with time zone,
    finished_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL DEFAULT now(),
    updated_at timestamp with time zone NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, id)
);
