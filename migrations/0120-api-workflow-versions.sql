CREATE TABLE IF NOT EXISTS public.scarlett_api_workflow_versions (
    org text NOT NULL CHECK (octet_length(org) BETWEEN 1 AND 256),
    project_id uuid NOT NULL,
    workflow_version_id bytea NOT NULL CHECK (octet_length(workflow_version_id) = 32),
    entrypoint text NOT NULL CHECK (octet_length(entrypoint) BETWEEN 1 AND 240),
    workflow_name text NOT NULL CHECK (octet_length(workflow_name) BETWEEN 1 AND 512),
    workflow_slug text NOT NULL CHECK (octet_length(workflow_slug) BETWEEN 1 AND 512),
    canonical_bytes bytea NOT NULL CHECK (octet_length(canonical_bytes) BETWEEN 1 AND 2097152),
    dependencies jsonb NOT NULL CHECK (jsonb_typeof(dependencies) = 'object'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, workflow_version_id)
);

CREATE INDEX IF NOT EXISTS scarlett_api_workflow_versions_page
    ON public.scarlett_api_workflow_versions
    (org, project_id, created_at DESC, workflow_version_id DESC);

CREATE INDEX IF NOT EXISTS scarlett_api_workflow_versions_workflow
    ON public.scarlett_api_workflow_versions
    (org, project_id, workflow_slug, created_at DESC, workflow_version_id DESC);

CREATE TABLE IF NOT EXISTS public.scarlett_api_run_definitions (
    org text NOT NULL,
    project_id uuid NOT NULL,
    run_id text NOT NULL,
    workflow_version_id bytea NOT NULL,
    workflow_name text NOT NULL,
    workflow_slug text NOT NULL,
    entrypoint text NOT NULL,
    source text NOT NULL,
    graph_name text NOT NULL,
    node_count bigint NOT NULL CHECK (node_count >= 0),
    edge_count bigint NOT NULL CHECK (edge_count >= 0),
    title text NOT NULL,
    goal text NOT NULL DEFAULT '',
    target jsonb NOT NULL,
    environment_id text NOT NULL,
    parent_id text,
    labels jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_by jsonb NOT NULL DEFAULT '{"kind":"system","system_kind":"engine"}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, run_id),
    FOREIGN KEY (org, project_id, workflow_version_id)
        REFERENCES public.scarlett_api_workflow_versions(org, project_id, workflow_version_id) ON DELETE RESTRICT
);

ALTER TABLE public.scarlett_api_run_definitions
    ADD COLUMN IF NOT EXISTS created_by jsonb NOT NULL
    DEFAULT '{"kind":"system","system_kind":"engine"}'::jsonb;

CREATE INDEX IF NOT EXISTS scarlett_api_run_definitions_workflow
    ON public.scarlett_api_run_definitions(org, project_id, workflow_slug, created_at DESC, run_id DESC);

CREATE INDEX IF NOT EXISTS scarlett_api_run_definitions_parent
    ON public.scarlett_api_run_definitions(org, project_id, parent_id);

CREATE OR REPLACE FUNCTION public.reject_scarlett_api_workflow_version_mutation()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'workflow versions are immutable';
END
$$;

DROP TRIGGER IF EXISTS scarlett_api_workflow_versions_immutable
    ON public.scarlett_api_workflow_versions;
CREATE TRIGGER scarlett_api_workflow_versions_immutable
    BEFORE UPDATE OR DELETE ON public.scarlett_api_workflow_versions
    FOR EACH ROW EXECUTE FUNCTION public.reject_scarlett_api_workflow_version_mutation();
