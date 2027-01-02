CREATE TABLE IF NOT EXISTS public.scarlett_api_session_turn_leases (
    org_id text NOT NULL,
    project_id text NOT NULL,
    session_id text NOT NULL,
    turn_id text NOT NULL,
    owner text NOT NULL,
    fencing bigint NOT NULL DEFAULT 1 CHECK (fencing >= 1),
    heartbeat_at bigint NOT NULL,
    PRIMARY KEY (org_id, project_id, session_id)
);
