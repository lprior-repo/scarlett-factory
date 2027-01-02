CREATE TABLE IF NOT EXISTS public.factory_study_observations (
    org_id text NOT NULL, project_id text NOT NULL, study_id uuid NOT NULL,
    observation_id uuid NOT NULL, work_item_id text NOT NULL, arm text NOT NULL,
    metric_value double precision, guardrails jsonb NOT NULL CHECK (jsonb_typeof(guardrails)='object' AND pg_column_size(guardrails)<=8192),
    cost_microusd bigint NOT NULL CHECK (cost_microusd >= 0), failure text,
    environment jsonb NOT NULL CHECK (jsonb_typeof(environment)='object' AND pg_column_size(environment)<=8192),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id,project_id,observation_id),
    FOREIGN KEY (org_id,project_id,study_id) REFERENCES public.factory_studies(org_id,project_id,id)
);
CREATE INDEX IF NOT EXISTS factory_study_observations_arm ON public.factory_study_observations(org_id,project_id,study_id,arm,recorded_at,observation_id);
CREATE TABLE IF NOT EXISTS public.factory_study_decisions (
    org_id text NOT NULL, project_id text NOT NULL, study_id uuid NOT NULL,
    decision_id uuid NOT NULL, decided_by text NOT NULL, decision text NOT NULL CHECK (decision IN ('confirmed','partial','refuted','inconclusive','keep','roll_back')),
    evidence jsonb NOT NULL CHECK (jsonb_typeof(evidence)='object' AND pg_column_size(evidence)<=32768),
    decided_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id,project_id,decision_id), UNIQUE (org_id,project_id,study_id),
    FOREIGN KEY (org_id,project_id,study_id) REFERENCES public.factory_studies(org_id,project_id,id)
);
CREATE OR REPLACE TRIGGER factory_study_observations_frozen BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_study_observations FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();
CREATE OR REPLACE TRIGGER factory_study_decisions_frozen BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_study_decisions FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();
