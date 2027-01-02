CREATE TABLE IF NOT EXISTS public.clarity_decisions (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    interview_id uuid NOT NULL,
    clause integer NOT NULL,
    id text NOT NULL,
    choice jsonb NOT NULL,
    resolution jsonb NOT NULL CHECK (resolution->>'state' IN ('needs_owner','answered','defaulted')),
    escape boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, factory_project_id, interview_id, id),
    FOREIGN KEY (org_id, factory_project_id, interview_id, clause)
        REFERENCES public.clarity_work (org_id, factory_project_id, interview_id, clause)
);
CREATE INDEX IF NOT EXISTS clarity_decisions_pending ON public.clarity_decisions
    (org_id, factory_project_id, interview_id, clause) WHERE resolution->>'state'='needs_owner';
