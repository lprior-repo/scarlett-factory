CREATE TABLE IF NOT EXISTS public.scarlett_api_session_turn_event_outbox (
    org_id text NOT NULL,
    project_id text NOT NULL,
    session_id text NOT NULL,
    turn_id text NOT NULL,
    event_seq bigint NOT NULL CHECK (event_seq >= 1),
    event jsonb NOT NULL,
    PRIMARY KEY (org_id, project_id, session_id, turn_id, event_seq)
);

CREATE INDEX IF NOT EXISTS scarlett_api_session_turn_event_outbox_pending
    ON public.scarlett_api_session_turn_event_outbox
    (org_id, project_id, session_id, turn_id, event_seq);

CREATE TABLE IF NOT EXISTS public.scarlett_api_session_turn_event_retention (
    org_id text NOT NULL,
    project_id text NOT NULL,
    session_id text NOT NULL,
    turn_id text NOT NULL,
    next_seq bigint NOT NULL CHECK (next_seq >= 1),
    terminal_seq bigint CHECK (terminal_seq IS NULL OR terminal_seq >= 1),
    acknowledged_seq bigint NOT NULL CHECK (acknowledged_seq >= 0),
    PRIMARY KEY (org_id, project_id, session_id, turn_id)
);
