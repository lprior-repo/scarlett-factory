CREATE TABLE IF NOT EXISTS public.factory_benchmark_plans (
    org_id text NOT NULL,
    project_id text NOT NULL,
    trial_id text NOT NULL,
    frozen_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    observation_start timestamptz NOT NULL,
    observation_end timestamptz NOT NULL,
    plan jsonb NOT NULL,
    PRIMARY KEY (org_id, project_id, trial_id),
    CHECK (frozen_at < observation_start AND observation_start < observation_end),
    CHECK (octet_length(plan::text) <= 2097152),
    CHECK (plan->'manifest'->>'candidate_project' = project_id
       AND plan->'manifest'->>'org_id' = org_id AND plan->'manifest'->>'trial_id' = trial_id)
);

CREATE TABLE IF NOT EXISTS public.factory_benchmark_reports (
    org_id text NOT NULL,
    project_id text NOT NULL,
    trial_id text NOT NULL,
    captured_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    report jsonb NOT NULL CHECK (octet_length(report::text) <= 524288),
    evidence jsonb NOT NULL CHECK (octet_length(evidence::text) <= 8388608),
    PRIMARY KEY (org_id, project_id, trial_id),
    FOREIGN KEY (org_id, project_id, trial_id)
        REFERENCES public.factory_benchmark_plans (org_id, project_id, trial_id)
);

CREATE INDEX IF NOT EXISTS factory_benchmark_reports_recent
    ON public.factory_benchmark_reports (org_id, project_id, captured_at DESC, trial_id);

CREATE OR REPLACE TRIGGER factory_benchmark_plan_immutable
    BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_benchmark_plans
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();

CREATE OR REPLACE TRIGGER factory_benchmark_report_immutable
    BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_benchmark_reports
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();
