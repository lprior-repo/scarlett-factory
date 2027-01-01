CREATE TABLE IF NOT EXISTS public.scarlett_api_sessions (
    org_id text NOT NULL,
    project_id text NOT NULL,
    session_id text NOT NULL,
    seq bigint NOT NULL CHECK (seq >= 1),
    run_id text NOT NULL,
    turn_id text,
    event_name text NOT NULL,
    recorded_at_ms bigint NOT NULL,
    properties_json jsonb NOT NULL,
    PRIMARY KEY (org_id, project_id, session_id, seq)
);

CREATE INDEX IF NOT EXISTS scarlett_api_sessions_by_run
    ON public.scarlett_api_sessions (org_id, project_id, run_id, session_id, seq);
