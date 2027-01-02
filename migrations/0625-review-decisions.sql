CREATE TABLE IF NOT EXISTS public.factory_review_decisions (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    cadence text NOT NULL CHECK (cadence IN ('hourly','daily','weekly','monthly','quarterly')),
    review_from timestamptz NOT NULL,
    review_to timestamptz NOT NULL,
    decision_id text NOT NULL CHECK (length(decision_id) BETWEEN 1 AND 128),
    decision text NOT NULL CHECK (length(decision) BETWEEN 1 AND 64),
    decided_by text NOT NULL CHECK (length(decided_by) BETWEEN 1 AND 256),
    decided_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    evidence jsonb NOT NULL DEFAULT '{}'::jsonb,
    PRIMARY KEY (org_id, factory_project_id, cadence, review_from, decision_id)
);
CREATE INDEX IF NOT EXISTS factory_review_decisions_project_time ON public.factory_review_decisions (org_id, factory_project_id, cadence, decided_at DESC);
