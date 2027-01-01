DO $$
BEGIN
    IF to_regprocedure('public.scarlett_api_jsonb_key_count(jsonb)') IS NULL THEN
        CREATE FUNCTION public.scarlett_api_jsonb_key_count(value jsonb)
        RETURNS integer
        LANGUAGE sql
        IMMUTABLE
        STRICT
        AS 'SELECT count(*)::integer FROM jsonb_object_keys(value)';
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS public.scarlett_api_runs (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    request_digest bytea NOT NULL CHECK (octet_length(request_digest) = 32),
    title text NOT NULL CHECK (octet_length(title) <= 512),
    parent_run uuid,
    archived_at timestamptz,
    labels jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(labels) = 'object'),
    settings jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(settings) = 'object'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, run_id),
    CONSTRAINT scarlett_api_runs_run_fk FOREIGN KEY (run_id) REFERENCES flow.run (run_id) ON DELETE CASCADE,
    CHECK (octet_length(org) > 0 AND octet_length(org) <= 256),
    CHECK (octet_length(project_id) > 0 AND octet_length(project_id) <= 256),
    CHECK (public.scarlett_api_jsonb_key_count(labels) <= 64),
    CHECK (public.scarlett_api_jsonb_key_count(settings) <= 64)
);

DO $$
BEGIN
    IF to_regclass('public.scarlett_api_runs_run_id') IS NULL THEN
        CREATE UNIQUE INDEX scarlett_api_runs_run_id
            ON public.scarlett_api_runs (run_id);
    END IF;
    IF to_regclass('public.scarlett_api_runs_page') IS NULL THEN
        CREATE INDEX scarlett_api_runs_page
            ON public.scarlett_api_runs (org, project_id, created_at DESC, run_id DESC);
    END IF;
    IF to_regclass('public.scarlett_api_runs_page_active') IS NULL THEN
        CREATE INDEX scarlett_api_runs_page_active
            ON public.scarlett_api_runs (org, project_id, created_at DESC, run_id DESC)
            WHERE archived_at IS NULL;
    END IF;
    IF to_regclass('public.scarlett_api_runs_parent') IS NULL THEN
        CREATE INDEX scarlett_api_runs_parent
            ON public.scarlett_api_runs (org, project_id, parent_run)
            WHERE parent_run IS NOT NULL;
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS public.scarlett_api_run_alias (
    org text NOT NULL,
    project_id text NOT NULL,
    alias text NOT NULL CHECK (octet_length(alias) BETWEEN 1 AND 256),
    run_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, alias),
    CONSTRAINT scarlett_api_run_alias_run_fk FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE,
    CHECK (octet_length(org) > 0 AND octet_length(org) <= 256),
    CHECK (octet_length(project_id) > 0 AND octet_length(project_id) <= 256)
);

DO $$
BEGIN
    IF to_regclass('public.scarlett_api_run_alias_run') IS NULL THEN
        CREATE INDEX scarlett_api_run_alias_run
            ON public.scarlett_api_run_alias (org, project_id, run_id);
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS public.scarlett_api_run_records (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    seq bigint NOT NULL CHECK (seq > 0),
    kind text NOT NULL CHECK (kind IN ('run.title', 'run.parent', 'run.archived', 'run.unarchived')),
    body jsonb NOT NULL CHECK (jsonb_typeof(body) = 'object'),
    at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, run_id, seq),
    CONSTRAINT scarlett_api_run_records_run_fk FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE
);

DO $$
BEGIN
    IF to_regprocedure('public.scarlett_api_run_records_immutable()') IS NULL THEN
        CREATE FUNCTION public.scarlett_api_run_records_immutable()
        RETURNS trigger
        LANGUAGE plpgsql
        AS 'BEGIN RAISE EXCEPTION ''scarlett_api_run_records is append-only''; END;';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_api_run_records'::regclass
          AND tgname = 'scarlett_api_run_records_no_update'
    ) THEN
        CREATE TRIGGER scarlett_api_run_records_no_update
            BEFORE UPDATE ON public.scarlett_api_run_records
            FOR EACH ROW EXECUTE FUNCTION public.scarlett_api_run_records_immutable();
    END IF;
END
$$;
