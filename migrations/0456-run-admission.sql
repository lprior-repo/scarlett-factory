ALTER TABLE public.scarlett_api_runs
    ADD COLUMN IF NOT EXISTS flow_graph_digest bytea;

ALTER TABLE public.scarlett_api_runs
    ADD COLUMN IF NOT EXISTS started_by jsonb;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.scarlett_api_runs'::regclass
          AND conname = 'scarlett_api_runs_flow_graph_digest_fkey'
    ) THEN
        ALTER TABLE public.scarlett_api_runs
            ADD CONSTRAINT scarlett_api_runs_flow_graph_digest_fkey
            FOREIGN KEY (flow_graph_digest) REFERENCES flow.graph(digest);
    END IF;
END
$$;

ALTER TABLE public.scarlett_api_runs
    DROP CONSTRAINT IF EXISTS scarlett_api_runs_flow_graph_digest_length;
ALTER TABLE public.scarlett_api_runs
    ADD CONSTRAINT scarlett_api_runs_flow_graph_digest_length
    CHECK (flow_graph_digest IS NULL OR octet_length(flow_graph_digest) = 32);
