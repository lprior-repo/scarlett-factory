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

CREATE TABLE IF NOT EXISTS factory_cost_call_reservations (
    budget_id uuid NOT NULL REFERENCES factory_cost_budgets(id),
    ticket_id uuid NOT NULL,
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    pending_start_id uuid NOT NULL,
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    call_number bigint NOT NULL,
    work_item_id text NOT NULL,
    unit text NOT NULL CHECK (unit IN ('microUsd', 'calls')),
    period_from timestamptz NOT NULL,
    period_to timestamptz NOT NULL,
    amount bigint NOT NULL CHECK (amount > 0),
    remaining bigint NOT NULL CHECK (remaining >= 0),
    actual_microusd bigint CHECK (actual_microusd >= 0),
    status text NOT NULL DEFAULT 'held' CHECK (status IN ('held', 'unknown', 'settled')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (budget_id, ticket_id),
    UNIQUE (ticket_id, budget_id)
);
CREATE INDEX IF NOT EXISTS factory_cost_call_reservations_period_idx ON factory_cost_call_reservations
    (budget_id, period_from, period_to, status);
CREATE INDEX IF NOT EXISTS factory_cost_call_reservations_attempt_idx ON factory_cost_call_reservations
    (pending_start_id, work_item_generation, attempt_ordinal);

CREATE TABLE IF NOT EXISTS factory_cost_approvals (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    budget_id uuid NOT NULL REFERENCES factory_cost_budgets(id),
    pending_start_id uuid,
    work_item_id text NOT NULL,
    requested_by text NOT NULL,
    owner_id text NOT NULL,
    requested_limit bigint NOT NULL CHECK (requested_limit > 0),
    reason text NOT NULL,
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'dismissed')),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    expires_at timestamptz,
    decided_at timestamptz,
    decided_by text,
    dismissal_reason text,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_cost_approvals_one_pending ON factory_cost_approvals
    (budget_id, work_item_id) WHERE status = 'pending';
CREATE INDEX IF NOT EXISTS factory_cost_approvals_project_idx ON factory_cost_approvals
    (org_id, project_id, status, created_at DESC);

CREATE TABLE IF NOT EXISTS factory_routing_recommendations (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    owner_id text NOT NULL,
    role text NOT NULL,
    from_provider text NOT NULL,
    from_model text NOT NULL,
    to_provider text NOT NULL,
    to_model text NOT NULL,
    evidence_from timestamptz NOT NULL,
    evidence_to timestamptz NOT NULL,
    sample_count bigint NOT NULL CHECK (sample_count >= 5),
    tries bigint NOT NULL CHECK (tries > 0),
    escalations bigint NOT NULL CHECK (escalations >= 0),
    spend_microusd bigint,
    outcome_points numeric,
    cost_per_outcome_micros bigint,
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'applied', 'dismissed')),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    reason text NOT NULL,
    dismissal_reason text,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX IF NOT EXISTS factory_routing_recommendations_project_idx ON factory_routing_recommendations
    (org_id, project_id, status, created_at DESC);

CREATE TABLE IF NOT EXISTS factory_project_routing (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    role text NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    version bigint NOT NULL CHECK (version > 0),
    recommendation_id uuid NOT NULL REFERENCES factory_routing_recommendations(id),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, project_id, role)
);

CREATE TABLE IF NOT EXISTS factory_cost_idempotency (
    org_id text NOT NULL,
    project_id uuid NOT NULL,
    operation text NOT NULL,
    idempotency_key text NOT NULL,
    request_hash text NOT NULL,
    status smallint NOT NULL,
    response jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, project_id, operation, idempotency_key)
);
