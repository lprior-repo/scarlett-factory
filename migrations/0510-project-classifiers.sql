CREATE TABLE IF NOT EXISTS public.scarlett_project_classifiers (
    org_id text NOT NULL,
    project_id uuid NOT NULL REFERENCES public.projects(id) ON DELETE CASCADE,
    id uuid NOT NULL,
    name text NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    instructions text NOT NULL,
    labels jsonb NOT NULL,
    PRIMARY KEY (org_id, project_id, id),
    UNIQUE (org_id, project_id, name)
);
