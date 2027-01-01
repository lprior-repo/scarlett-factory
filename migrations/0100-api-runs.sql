CREATE OR REPLACE FUNCTION public.scarlett_api_jsonb_key_count(value jsonb)
RETURNS integer
LANGUAGE sql
IMMUTABLE
STRICT
AS $$
    SELECT count(*)::integer FROM jsonb_object_keys(value);
$$;

CREATE TABLE IF NOT EXISTS public.scarlett_api_runs (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    title text NOT NULL CHECK (octet_length(title) <= 512),
    parent_run uuid,
    archived_at timestamptz,
    labels jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(labels) = 'object'),
    settings jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(settings) = 'object'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, run_id),
    CHECK (octet_length(org) > 0 AND octet_length(org) <= 256),
    CHECK (octet_length(project_id) > 0 AND octet_length(project_id) <= 256),
    CHECK (public.scarlett_api_jsonb_key_count(labels) <= 64),
    CHECK (public.scarlett_api_jsonb_key_count(settings) <= 64)
);

CREATE INDEX IF NOT EXISTS scarlett_api_runs_page
    ON public.scarlett_api_runs (org, project_id, created_at DESC, run_id DESC);

CREATE INDEX IF NOT EXISTS scarlett_api_runs_parent
    ON public.scarlett_api_runs (org, project_id, parent_run)
    WHERE parent_run IS NOT NULL;

CREATE TABLE IF NOT EXISTS public.scarlett_api_run_alias (
    org text NOT NULL,
    project_id text NOT NULL,
    alias text NOT NULL CHECK (octet_length(alias) BETWEEN 1 AND 256),
    run_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, alias),
    CHECK (octet_length(org) > 0 AND octet_length(org) <= 256),
    CHECK (octet_length(project_id) > 0 AND octet_length(project_id) <= 256)
);

CREATE INDEX IF NOT EXISTS scarlett_api_run_alias_run
    ON public.scarlett_api_run_alias (org, project_id, run_id);
