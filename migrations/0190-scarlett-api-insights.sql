DO $migration$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'scarlett_insights_reader') THEN
        CREATE ROLE scarlett_insights_reader NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOBYPASSRLS;
    END IF;
END
$migration$;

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

ALTER TABLE public.scarlett_api_saved_queries ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.scarlett_api_saved_queries FORCE ROW LEVEL SECURITY;
ALTER TABLE public.scarlett_api_query_history ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.scarlett_api_query_history FORCE ROW LEVEL SECURITY;

DO $migration$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_policies WHERE schemaname = 'public' AND tablename = 'scarlett_api_saved_queries' AND policyname = 'scarlett_insights_project') THEN
        CREATE POLICY scarlett_insights_project ON public.scarlett_api_saved_queries
            USING (org = current_setting('scarlett.org_id', true) AND project = current_setting('scarlett.project_id', true))
            WITH CHECK (org = current_setting('scarlett.org_id', true) AND project = current_setting('scarlett.project_id', true));
    END IF;
    IF NOT EXISTS (SELECT FROM pg_policies WHERE schemaname = 'public' AND tablename = 'scarlett_api_query_history' AND policyname = 'scarlett_insights_project') THEN
        CREATE POLICY scarlett_insights_project ON public.scarlett_api_query_history
            USING (org = current_setting('scarlett.org_id', true) AND project = current_setting('scarlett.project_id', true))
            WITH CHECK (org = current_setting('scarlett.org_id', true) AND project = current_setting('scarlett.project_id', true));
    END IF;
END
$migration$;

REVOKE ALL ON ALL TABLES IN SCHEMA public FROM scarlett_insights_reader;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO scarlett_insights_reader;
REVOKE ALL ON SCHEMA public FROM scarlett_insights_reader;
GRANT USAGE ON SCHEMA public TO scarlett_insights_reader;
