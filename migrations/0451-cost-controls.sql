CREATE TABLE IF NOT EXISTS factory_cost_project_state (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    PRIMARY KEY (org_id, project_id)
);

CREATE TABLE IF NOT EXISTS factory_cost_budgets (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    owner_id text NOT NULL,
    goal_id text,
    tier text NOT NULL CHECK (tier IN ('cheap', 'mid', 'smart')),
    unit text NOT NULL CHECK (unit IN ('microUsd', 'milliGpuHours', 'calls')),
    period text NOT NULL CHECK (period IN ('daily', 'weekly', 'monthly')),
    limit_amount bigint NOT NULL CHECK (limit_amount > 0),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_cost_budgets_scope_unique ON factory_cost_budgets
    (org_id, project_id, COALESCE(goal_id, ''), tier, period, unit);
CREATE INDEX IF NOT EXISTS factory_cost_budgets_project_idx ON factory_cost_budgets (org_id, project_id);

CREATE TABLE IF NOT EXISTS factory_cost_dispatch_context (
    pending_start_id uuid NOT NULL,
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    work_item_id text NOT NULL,
    role text NOT NULL,
    tier text NOT NULL,
    requested_by text NOT NULL,
    owner_id text NOT NULL,
    approval_id uuid NOT NULL,
    admitted_at timestamptz NOT NULL,
    PRIMARY KEY (pending_start_id, work_item_generation, attempt_ordinal)
);

CREATE TABLE IF NOT EXISTS factory_cost_attempt_grants (
    budget_id uuid NOT NULL REFERENCES factory_cost_budgets(id),
    pending_start_id uuid NOT NULL,
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    period_from timestamptz NOT NULL,
    period_to timestamptz NOT NULL,
    amount bigint NOT NULL CHECK (amount > 0),
    remaining bigint NOT NULL CHECK (remaining >= 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (budget_id, pending_start_id, work_item_generation, attempt_ordinal)
);
CREATE INDEX IF NOT EXISTS factory_cost_attempt_grants_period_idx ON factory_cost_attempt_grants
    (budget_id, period_from, period_to);

CREATE TABLE IF NOT EXISTS factory_cost_calls (
    id uuid PRIMARY KEY,
    budget_id uuid NOT NULL REFERENCES factory_cost_budgets(id),
    pending_start_id uuid NOT NULL,
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    call_number bigint NOT NULL CHECK (call_number > 0),
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    role text NOT NULL,
    tier text NOT NULL,
    requested_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    cap bigint NOT NULL CHECK (cap > 0),
    state text NOT NULL CHECK (state IN ('reserved', 'settled', 'released', 'expired')),
    actual bigint,
    actual_at timestamptz,
    external_reference text,
    settled_at timestamptz,
    CHECK ((state = 'reserved') = (actual IS NULL AND actual_at IS NULL AND settled_at IS NULL)),
    CHECK (state = 'reserved' OR actual >= 0),
    CHECK (state NOT IN ('settled', 'released') OR actual_at IS NOT NULL),
    CHECK (state <> 'settled' OR (external_reference IS NOT NULL AND settled_at IS NOT NULL)),
    CHECK (state <> 'expired' OR actual_at IS NOT NULL)
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_cost_calls_attempt_unique ON factory_cost_calls
    (budget_id, pending_start_id, work_item_generation, attempt_ordinal, call_number);
CREATE UNIQUE INDEX IF NOT EXISTS factory_cost_calls_external_unique ON factory_cost_calls
    (budget_id, external_reference) WHERE external_reference IS NOT NULL;
CREATE INDEX IF NOT EXISTS factory_cost_calls_project_idx ON factory_cost_calls
    (org_id, project_id, requested_at);
CREATE INDEX IF NOT EXISTS factory_cost_calls_expiry_idx ON factory_cost_calls
    (expires_at) WHERE state = 'reserved';

CREATE TABLE IF NOT EXISTS factory_cost_idempotency (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    operation text NOT NULL,
    idempotency_key text NOT NULL,
    request_hash text NOT NULL,
    response jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, project_id, operation, idempotency_key)
);

CREATE TABLE IF NOT EXISTS factory_routing_recommendations (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    owner_id text NOT NULL,
    requested_by text NOT NULL,
    role text NOT NULL,
    from_provider text NOT NULL,
    from_model text NOT NULL,
    to_provider text NOT NULL,
    to_model text NOT NULL,
    reason text NOT NULL,
    samples bigint NOT NULL CHECK (samples > 0),
    escalation_rate double precision NOT NULL CHECK (escalation_rate >= 0 AND escalation_rate <= 1),
    cost_per_outcome_point numeric(20, 6),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'applied', 'dismissed')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    decided_at timestamptz,
    decided_by text
);
CREATE INDEX IF NOT EXISTS factory_routing_recommendations_project_idx
    ON factory_routing_recommendations (org_id, project_id, created_at DESC);

CREATE TABLE IF NOT EXISTS factory_cost_approvals (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    budget_id uuid NOT NULL REFERENCES factory_cost_budgets(id),
    owner_id text NOT NULL,
    requested_by text NOT NULL,
    current_limit bigint NOT NULL CHECK (current_limit >= 0),
    requested_limit bigint NOT NULL CHECK (requested_limit > current_limit),
    spent bigint,
    blocked_work_item_ids jsonb NOT NULL,
    reason text NOT NULL,
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','approved','dismissed','expired')),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    pending_start_id uuid,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz,
    decided_at timestamptz,
    decided_by text
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_cost_approvals_blocked_start_unique
    ON factory_cost_approvals (org_id,project_id,budget_id,pending_start_id)
    WHERE status='pending' AND pending_start_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS factory_cost_approvals_page_idx
    ON factory_cost_approvals (org_id,project_id,created_at DESC,id DESC);

CREATE TABLE IF NOT EXISTS factory_project_routing (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    role text NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    recommendation_id uuid NOT NULL REFERENCES factory_routing_recommendations(id),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, project_id, role)
);
