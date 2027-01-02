CREATE TABLE IF NOT EXISTS public.scarlett_api_run_pull_requests (
    org_id text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    state text NOT NULL CHECK (state IN ('link', 'creation')),
    status text NOT NULL,
    creation_id text,
    owner text,
    repo text,
    number bigint CHECK (number IS NULL OR number >= 0),
    html_url text,
    model text,
    force boolean,
    error text,
    requested_at timestamptz,
    updated_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, run_id, state),
    CHECK (
        (state = 'link' AND status = 'linked')
        OR (state = 'creation' AND status IN ('pending', 'succeeded', 'failed'))
    )
);

CREATE INDEX IF NOT EXISTS scarlett_api_run_pull_requests_pending_idx
    ON public.scarlett_api_run_pull_requests (requested_at)
    WHERE state = 'creation' AND status = 'pending';
