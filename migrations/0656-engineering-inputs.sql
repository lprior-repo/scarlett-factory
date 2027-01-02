CREATE TABLE IF NOT EXISTS public.engineering_inputs (
    org_id text NOT NULL,
    project_id text NOT NULL,
    instance_key text NOT NULL,
    scope_id text NOT NULL,
    result uuid NOT NULL,
    premise uuid NOT NULL,
    relation text NOT NULL CHECK (relation IN ('depends_on','evidence','contract','vendored_from','requirement','tree','compiler','snapshot','policy','test','environment')),
    valid_from timestamptz NOT NULL,
    valid_until timestamptz CHECK (valid_until >= valid_from),
    PRIMARY KEY (result, premise, relation),
    CHECK (result <> premise),
    FOREIGN KEY (org_id, project_id, instance_key, scope_id, result)
        REFERENCES public.engineering_finding_revisions(org_id, project_id, instance_key, scope_id, id),
    FOREIGN KEY (org_id, project_id, instance_key, scope_id, premise)
        REFERENCES public.engineering_finding_revisions(org_id, project_id, instance_key, scope_id, id)
);
CREATE INDEX IF NOT EXISTS engineering_reverse ON public.engineering_inputs (premise, result, relation);
