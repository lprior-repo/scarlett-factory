CREATE TABLE IF NOT EXISTS public.factory_scheduled_reports (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    claim_id text NOT NULL,
    report_kind text NOT NULL CHECK (report_kind IN ('daily','weekly')),
    scheduled_at timestamptz NOT NULL,
    report jsonb NOT NULL,
    PRIMARY KEY (org_id, project_id, claim_id)
);
