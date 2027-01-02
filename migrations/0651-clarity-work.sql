CREATE TABLE IF NOT EXISTS public.clarity_work (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    interview_id uuid NOT NULL,
    clause integer NOT NULL CHECK (clause BETWEEN 1 AND 16),
    card_id text NOT NULL,
    work_item_id text NOT NULL,
    depends_on integer[] NOT NULL CHECK (cardinality(depends_on) <= 16),
    acceptance_check jsonb NOT NULL,
    PRIMARY KEY (org_id, factory_project_id, interview_id, clause),
    UNIQUE (org_id, factory_project_id, card_id),
    UNIQUE (org_id, factory_project_id, work_item_id),
    FOREIGN KEY (org_id, factory_project_id, interview_id)
        REFERENCES public.clarity_interviews (org_id, factory_project_id, id)
);
