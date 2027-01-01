CREATE TABLE IF NOT EXISTS public.scarlett_api_workflow_versions (
    org text NOT NULL CHECK (octet_length(org) BETWEEN 1 AND 256),
    project_id uuid NOT NULL,
    workflow_version_id bytea NOT NULL CHECK (octet_length(workflow_version_id) = 32),
    entrypoint text NOT NULL CHECK (octet_length(entrypoint) BETWEEN 1 AND 240),
    canonical_bytes bytea NOT NULL CHECK (octet_length(canonical_bytes) BETWEEN 1 AND 2097152),
    dependencies jsonb NOT NULL CHECK (jsonb_typeof(dependencies) = 'object'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, workflow_version_id)
);

CREATE INDEX IF NOT EXISTS scarlett_api_workflow_versions_page
    ON public.scarlett_api_workflow_versions
    (org, project_id, created_at DESC, workflow_version_id DESC);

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
