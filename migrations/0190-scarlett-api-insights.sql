CREATE TABLE IF NOT EXISTS public.scarlett_api_saved_queries (
    id text PRIMARY KEY,
    org text NOT NULL,
    project text NOT NULL,
    name text NOT NULL,
    sql text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS scarlett_api_saved_queries_scope_idx ON public.scarlett_api_saved_queries (org, project, created_at, id);
CREATE TABLE IF NOT EXISTS public.scarlett_api_query_history (
    id text PRIMARY KEY,
    org text NOT NULL,
    project text NOT NULL,
    sql text NOT NULL,
    timestamp timestamptz NOT NULL DEFAULT now(),
    elapsed double precision NOT NULL,
    row_count bigint NOT NULL
);
CREATE INDEX IF NOT EXISTS scarlett_api_query_history_scope_idx ON public.scarlett_api_query_history (org, project, timestamp DESC, id);

DO $migration$
DECLARE
    relation text;
BEGIN
    FOREACH relation IN ARRAY ARRAY['scarlett_api_saved_queries', 'scarlett_api_query_history'] LOOP
        IF NOT (SELECT relrowsecurity AND NOT relforcerowsecurity FROM pg_catalog.pg_class WHERE oid = format('public.%I', relation)::regclass) THEN
            EXECUTE format('ALTER TABLE public.%I ENABLE ROW LEVEL SECURITY', relation);
            EXECUTE format('ALTER TABLE public.%I NO FORCE ROW LEVEL SECURITY', relation);
        END IF;
        IF NOT EXISTS (SELECT FROM pg_catalog.pg_policies WHERE schemaname = 'public' AND tablename = relation AND policyname = 'scarlett_insights_project') THEN
            EXECUTE format(
                'CREATE POLICY scarlett_insights_project ON public.%I '
                'USING (org = current_setting(''scarlett.org_id'', true) AND project = current_setting(''scarlett.project_id'', true)) '
                'WITH CHECK (org = current_setting(''scarlett.org_id'', true) AND project = current_setting(''scarlett.project_id'', true))',
                relation
            );
        END IF;
    END LOOP;
END
$migration$;

CREATE SCHEMA IF NOT EXISTS scarlett_insights;

CREATE OR REPLACE FUNCTION scarlett_insights.bounded_text(value text)
RETURNS text LANGUAGE plpgsql IMMUTABLE STRICT
AS $fn$
BEGIN
    IF pg_catalog.octet_length(value) > 262144 THEN
        RAISE EXCEPTION 'a value is larger than 262144 bytes' USING ERRCODE = '54000';
    END IF;
    RETURN value;
END;
$fn$;

CREATE OR REPLACE FUNCTION scarlett_insights.bounded_row(cells text[])
RETURNS text[] LANGUAGE plpgsql IMMUTABLE STRICT
AS $fn$
DECLARE
    cell text;
    total bigint := 0;
BEGIN
    FOREACH cell IN ARRAY cells LOOP
        total := total + coalesce(pg_catalog.octet_length(cell), 0);
        IF total > 262144 THEN
            RAISE EXCEPTION 'a row is larger than 262144 bytes' USING ERRCODE = '54000';
        END IF;
    END LOOP;
    RETURN cells;
END;
$fn$;

REVOKE ALL ON FUNCTION scarlett_insights.bounded_text(text), scarlett_insights.bounded_row(text[]) FROM PUBLIC;

DO $migration$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'scarlett_insights_reader') THEN
        BEGIN
            CREATE ROLE scarlett_insights_reader NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOBYPASSRLS;
        EXCEPTION
            WHEN duplicate_object OR unique_violation THEN
                NULL;
            WHEN insufficient_privilege THEN
                RAISE WARNING 'the role scarlett_insights_reader is missing and this login may not create it; insight queries stay unavailable until an administrator creates it and grants it to this login';
                RETURN;
        END;
    END IF;
    IF NOT pg_catalog.pg_has_role(
        current_user,
        'scarlett_insights_reader',
        CASE WHEN current_setting('server_version_num')::int >= 160000 THEN 'SET' ELSE 'MEMBER' END
    ) THEN
        BEGIN
            EXECUTE format('GRANT scarlett_insights_reader TO %I', current_user);
        EXCEPTION WHEN insufficient_privilege THEN
            RAISE WARNING 'this login may not use the role scarlett_insights_reader; insight queries stay unavailable until an administrator grants it';
        END;
    END IF;
    GRANT USAGE ON SCHEMA public, scarlett_insights TO scarlett_insights_reader;
    GRANT SELECT ON public.scarlett_api_saved_queries, public.scarlett_api_query_history TO scarlett_insights_reader;
    GRANT EXECUTE ON FUNCTION scarlett_insights.bounded_text(text), scarlett_insights.bounded_row(text[]) TO scarlett_insights_reader;
END
$migration$;
