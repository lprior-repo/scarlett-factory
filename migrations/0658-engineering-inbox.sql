CREATE TABLE IF NOT EXISTS public.engineering_notices (
    org_id text NOT NULL,
    project_id text NOT NULL,
    instance_key text NOT NULL,
    scope_id text NOT NULL,
    finding uuid NOT NULL,
    recipient text NOT NULL,
    card_id uuid,
    sent_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (org_id, project_id, instance_key, scope_id, finding)
        REFERENCES public.engineering_finding_revisions(org_id, project_id, instance_key, scope_id, id)
);
CREATE INDEX IF NOT EXISTS engineering_inbox ON public.engineering_notices (org_id, project_id, instance_key, recipient, sent_at DESC);
