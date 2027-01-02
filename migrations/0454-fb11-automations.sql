CREATE TABLE IF NOT EXISTS public.scarlett_api_automations (
    org text NOT NULL,
    project text NOT NULL,
    id text NOT NULL,
    revision text NOT NULL CHECK (revision ~ '^[0-9a-f]{64}$'),
    name text NOT NULL,
    description text,
    environment_id text,
    last_error text,
    target_repository text NOT NULL,
    target_branch text NOT NULL,
    target_tag text,
    target_sha text,
    target_workflow text NOT NULL,
    workflow_source_repository text,
    workflow_source_branch text,
    workflow_source_tag text,
    workflow_source_sha text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project, id),
    CONSTRAINT scarlett_api_automations_environment_fk
        FOREIGN KEY (org, project, environment_id)
        REFERENCES public.scarlett_api_environments (org_id, project_id, id),
    CHECK (octet_length(org) BETWEEN 1 AND 256),
    CHECK (octet_length(project) BETWEEN 1 AND 256),
    CHECK (octet_length(id) BETWEEN 1 AND 63)
);

CREATE INDEX IF NOT EXISTS scarlett_api_automations_environment
    ON public.scarlett_api_automations (org, project, environment_id);

CREATE TABLE IF NOT EXISTS public.scarlett_api_automation_triggers (
    org text NOT NULL,
    project text NOT NULL,
    automation_id text NOT NULL,
    id text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('api', 'schedule')),
    enabled boolean NOT NULL,
    expression text,
    position integer NOT NULL,
    PRIMARY KEY (org, project, automation_id, id),
    UNIQUE (org, project, automation_id, position),
    CONSTRAINT scarlett_api_automation_triggers_parent_fk
        FOREIGN KEY (org, project, automation_id)
        REFERENCES public.scarlett_api_automations (org, project, id) ON DELETE CASCADE,
    CHECK ((kind = 'schedule' AND expression IS NOT NULL) OR (kind = 'api' AND expression IS NULL))
);

CREATE INDEX IF NOT EXISTS scarlett_api_automation_triggers_automation
    ON public.scarlett_api_automation_triggers (org, project, automation_id, id);

CREATE TABLE IF NOT EXISTS public.scarlett_api_automation_runs (
    org text NOT NULL,
    project text NOT NULL,
    automation_id text NOT NULL,
    run_id uuid NOT NULL,
    trigger_id text NOT NULL,
    automation_name text NOT NULL,
    workflow_source_json jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project, run_id),
    CONSTRAINT scarlett_api_automation_runs_run_fk
        FOREIGN KEY (org, project, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS scarlett_api_automation_runs_page
    ON public.scarlett_api_automation_runs (org, project, automation_id, created_at DESC, run_id DESC);
