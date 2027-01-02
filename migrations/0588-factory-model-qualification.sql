CREATE TABLE IF NOT EXISTS public.factory_model_incumbents (
    org_id text NOT NULL,
    project_id text NOT NULL,
    role text NOT NULL,
    tier text NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    PRIMARY KEY (org_id, project_id, role, tier)
);
CREATE TABLE IF NOT EXISTS public.factory_model_qualifications (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id text NOT NULL,
    project_id text NOT NULL,
    role text NOT NULL,
    tier text NOT NULL,
    baseline_provider text NOT NULL,
    baseline_model text NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    dataset_id text NOT NULL,
    dataset_version integer NOT NULL CHECK (dataset_version > 0),
    checks jsonb NOT NULL CHECK (jsonb_typeof(checks)='array' AND jsonb_array_length(checks) BETWEEN 1 AND 8),
    measured_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX IF NOT EXISTS factory_model_qualifications_rollout
    ON public.factory_model_qualifications (org_id, project_id, role, tier, provider, model, baseline_provider, baseline_model, measured_at DESC);
