CREATE TABLE IF NOT EXISTS public.engineering_work (
    org_id text NOT NULL,
    project_id text NOT NULL,
    instance_key text NOT NULL,
    scope_id text NOT NULL,
    finding uuid NOT NULL,
    card_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('plan','edit','check')),
    owner_id text NOT NULL CHECK (char_length(owner_id) BETWEEN 1 AND 256),
    assigned_by text NOT NULL,
    assigned_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    paused_at timestamptz,
    replaced_at timestamptz,
    PRIMARY KEY (finding, card_id, kind),
    CHECK (replaced_at IS NULL OR (paused_at IS NOT NULL AND replaced_at >= paused_at)),
    FOREIGN KEY (org_id, project_id, instance_key, scope_id, finding)
        REFERENCES public.engineering_finding_revisions(org_id, project_id, instance_key, scope_id, id)
);
CREATE INDEX IF NOT EXISTS engineering_pauses ON public.engineering_work (org_id, project_id, card_id)
    WHERE paused_at IS NOT NULL AND replaced_at IS NULL;
CREATE OR REPLACE FUNCTION public.engineering_paused(text,text,uuid) RETURNS boolean
LANGUAGE sql STABLE STRICT AS $$
    SELECT EXISTS (SELECT 1 FROM public.engineering_work WHERE org_id=$1 AND project_id=$2
        AND card_id=$3 AND paused_at IS NOT NULL AND replaced_at IS NULL);
$$;
