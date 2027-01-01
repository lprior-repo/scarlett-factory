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
    CHECK (octet_length(org) > 0 AND octet_length(org) <= 256),
    CHECK (octet_length(project_id) > 0 AND octet_length(project_id) <= 256),
    CHECK (public.scarlett_api_jsonb_key_count(labels) <= 64),
    CHECK (public.scarlett_api_jsonb_key_count(settings) <= 64)
);

ALTER TABLE public.scarlett_api_runs
    DROP CONSTRAINT IF EXISTS scarlett_api_runs_run_fk;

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

ALTER TABLE public.scarlett_api_runs
    ADD COLUMN IF NOT EXISTS control_status text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS prior_status text,
    ADD COLUMN IF NOT EXISTS status_reason text,
    ADD COLUMN IF NOT EXISTS failure_reason text,
    ADD COLUMN IF NOT EXISTS pending_control text,
    ADD COLUMN IF NOT EXISTS revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 1),
    ADD COLUMN IF NOT EXISTS channel text NOT NULL DEFAULT 'none' CHECK (channel IN ('none', 'available')),
    ADD COLUMN IF NOT EXISTS steerable boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS live_turn boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS checkpoint_push boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS questions jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(questions) = 'array'),
    ADD COLUMN IF NOT EXISTS timeline jsonb NOT NULL DEFAULT '{"entries":[],"forked_from":null}'::jsonb CHECK (jsonb_typeof(timeline) = 'object'),
    ADD COLUMN IF NOT EXISTS retried_from uuid,
    ADD COLUMN IF NOT EXISTS superseded_by uuid,
    ADD COLUMN IF NOT EXISTS workflow text,
    ADD COLUMN IF NOT EXISTS source text,
    ADD COLUMN IF NOT EXISTS context jsonb,
    ADD COLUMN IF NOT EXISTS engine_version integer,
    ADD COLUMN IF NOT EXISTS idempotency_key text;

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_api_runs_idempotency_key
    ON public.scarlett_api_runs (org, project_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_api_runs_submitted_id
    ON public.scarlett_api_runs (org, project_id, run_id)
    WHERE source IS NOT NULL;

CREATE INDEX IF NOT EXISTS scarlett_api_runs_workflow_page
    ON public.scarlett_api_runs (org, project_id, workflow, created_at DESC, run_id DESC)
    WHERE workflow IS NOT NULL;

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
