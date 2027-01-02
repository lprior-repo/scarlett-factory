CREATE TABLE IF NOT EXISTS public.scarlett_search_evidence (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    workspace_id text NOT NULL,
    user_id text NOT NULL,
    digest text NOT NULL CHECK (digest ~ '^[a-f0-9]{64}$'),
    body text NOT NULL CHECK (octet_length(body) BETWEEN 1 AND 3145728),
    PRIMARY KEY (org_id, project_id, workspace_id, user_id, digest)
);

CREATE TABLE IF NOT EXISTS public.scarlett_search_observations (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    workspace_id text NOT NULL,
    user_id text NOT NULL,
    decision_id text NOT NULL CHECK (decision_id ~ '^[a-f0-9]{64}$'),
    metrics jsonb NOT NULL,
    feedback jsonb,
    comparison jsonb,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, workspace_id, user_id, decision_id)
);

CREATE INDEX IF NOT EXISTS scarlett_search_recent_feedback ON public.scarlett_search_observations
    (org_id, project_id, workspace_id, user_id, updated_at DESC) WHERE feedback IS NOT NULL;
