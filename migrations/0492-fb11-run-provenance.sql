CREATE TABLE IF NOT EXISTS public.scarlett_api_run_provenance (
    org text NOT NULL,
    project text NOT NULL,
    run_id uuid NOT NULL,
    repository text NOT NULL,
    base_branch text NOT NULL,
    base_commit text NOT NULL CHECK (base_commit ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    run_branch text NOT NULL,
    workflow_source_repository text,
    workflow_source_branch text,
    workflow_source_resolved_sha text CHECK (workflow_source_resolved_sha IS NULL OR workflow_source_resolved_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project, run_id),
    CONSTRAINT scarlett_api_run_provenance_run_fk
        FOREIGN KEY (org, project, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE,
    CONSTRAINT scarlett_api_run_provenance_repository_safe
        CHECK (repository !~ '[?#]' AND repository !~ '^[^:]+://[^/@]+@'),
    CONSTRAINT scarlett_api_run_provenance_workflow_source_safe
        CHECK (workflow_source_repository IS NULL OR (workflow_source_repository !~ '[?#]' AND workflow_source_repository !~ '^[^:]+://[^/@]+@')),
    CONSTRAINT scarlett_api_run_provenance_workflow_source_complete
        CHECK (num_nonnulls(workflow_source_repository, workflow_source_branch, workflow_source_resolved_sha) IN (0, 3)),
    CHECK (octet_length(org) BETWEEN 1 AND 256),
    CHECK (octet_length(project) BETWEEN 1 AND 256),
    CHECK (octet_length(base_branch) BETWEEN 1 AND 255),
    CHECK (octet_length(run_branch) BETWEEN 1 AND 255)
);

DO $$
BEGIN
    IF to_regprocedure('public.scarlett_api_run_provenance_immutable()') IS NULL THEN
        CREATE FUNCTION public.scarlett_api_run_provenance_immutable()
        RETURNS trigger
        LANGUAGE plpgsql
        AS 'BEGIN RAISE EXCEPTION ''scarlett_api_run_provenance is immutable''; END;';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_api_run_provenance'::regclass
          AND tgname = 'scarlett_api_run_provenance_no_update'
    ) THEN
        CREATE TRIGGER scarlett_api_run_provenance_no_update
            BEFORE UPDATE ON public.scarlett_api_run_provenance
            FOR EACH ROW EXECUTE FUNCTION public.scarlett_api_run_provenance_immutable();
    END IF;
END
$$;
