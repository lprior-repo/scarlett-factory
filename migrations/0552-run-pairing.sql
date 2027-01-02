CREATE TABLE IF NOT EXISTS public.scarlett_run_pairs (
    pair_id uuid PRIMARY KEY,
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    stage_id text NOT NULL CHECK (octet_length(stage_id) BETWEEN 1 AND 256),
    node_label text NOT NULL,
    node text NOT NULL,
    execution integer NOT NULL,
    firing bigint NOT NULL,
    attempt integer NOT NULL,
    status text NOT NULL CHECK (status IN ('active', 'ended', 'failed')),
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    ended_at timestamptz,
    FOREIGN KEY (org, project_id, run_id) REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX IF NOT EXISTS scarlett_run_pairs_current ON public.scarlett_run_pairs (run_id) WHERE status = 'active';
CREATE TABLE IF NOT EXISTS public.scarlett_run_pair_events (
    pair_id uuid NOT NULL REFERENCES public.scarlett_run_pairs ON DELETE CASCADE,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    event_id uuid NOT NULL UNIQUE,
    kind text NOT NULL,
    body jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (pair_id, seq)
);
CREATE UNIQUE INDEX IF NOT EXISTS scarlett_pair_client_message ON public.scarlett_run_pair_events (pair_id, (body->>'client_message_id')) WHERE kind = 'user_message' AND body->>'client_message_id' IS NOT NULL;
