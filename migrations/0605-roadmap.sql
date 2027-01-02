CREATE TABLE IF NOT EXISTS public.factory_roadmap_items (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    card_id text NOT NULL,
    objective_id text NOT NULL,
    key_result_id text NOT NULL,
    hypothesis text NOT NULL CHECK (char_length(trim(hypothesis)) BETWEEN 1 AND 4096),
    expected_delta double precision NOT NULL CHECK (abs(expected_delta) > 0 AND abs(expected_delta) < 'Infinity'::float8),
    flow_item text NOT NULL CHECK (flow_item IN ('feature','defect','risk','debt')),
    plan_type text NOT NULL DEFAULT 'planned' CHECK (plan_type IN ('planned','unplanned','canceled','aged')),
    position integer NOT NULL CHECK (position >= 0),
    dependencies jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(dependencies) = 'array'),
    risk text CHECK (risk IS NULL OR char_length(risk) <= 2048),
    state text NOT NULL DEFAULT 'proposed' CHECK (state IN ('proposed','approved','canceled','aged')),
    proposed_by text NOT NULL,
    approved_by text,
    approved_goal text,
    approved_budget jsonb,
    capacity_override integer CHECK (capacity_override BETWEEN 1 AND 100),
    CHECK ((state <> 'approved') OR (approved_by IS NOT NULL AND approved_goal IS NOT NULL AND approved_budget IS NOT NULL)),
    CHECK (jsonb_array_length(dependencies) <= 16),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (org_id, factory_project_id, id),
    UNIQUE (org_id, factory_project_id, card_id)
);
CREATE INDEX IF NOT EXISTS factory_roadmap_scope_order ON public.factory_roadmap_items (org_id, factory_project_id, state, position, created_at);
CREATE TABLE IF NOT EXISTS public.factory_roadmap_events (
    id bigserial PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    roadmap_id uuid NOT NULL,
    actor text NOT NULL,
    action text NOT NULL CHECK (action IN ('proposed','approved','reordered','canceled','aged')),
    before_value jsonb NOT NULL DEFAULT '{}'::jsonb,
    after_value jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX IF NOT EXISTS factory_roadmap_events_scope_time ON public.factory_roadmap_events (org_id, factory_project_id, created_at);
