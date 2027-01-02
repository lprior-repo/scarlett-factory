CREATE TABLE IF NOT EXISTS factory_lane_admissions (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    reservation_id text NOT NULL,
    month_start date NOT NULL,
    lane text NOT NULL,
    tier text NOT NULL,
    size text NOT NULL,
    units bigint NOT NULL CHECK (units > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, factory_project_id, work_item_id, month_start)
);
CREATE INDEX IF NOT EXISTS factory_lane_admissions_capacity_idx ON factory_lane_admissions (org_id, factory_project_id, month_start, lane, tier);
CREATE TABLE IF NOT EXISTS factory_lane_capacity_holds (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    month_start date NOT NULL,
    lane text NOT NULL,
    tier text NOT NULL,
    unit_kind text NOT NULL CHECK (unit_kind IN ('items','size_units')),
    units_needed bigint NOT NULL CHECK (units_needed > 0),
    units_free bigint NOT NULL CHECK (units_free >= 0),
    reason text NOT NULL DEFAULT 'capacity',
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, factory_project_id, work_item_id, month_start)
);
CREATE TABLE IF NOT EXISTS factory_lane_capacity_grants (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    month_start date NOT NULL,
    lane text NOT NULL,
    tier text NOT NULL,
    unit_kind text NOT NULL CHECK (unit_kind IN ('items','size_units')),
    units bigint NOT NULL CHECK (units > 0),
    actor text NOT NULL,
    reason text NOT NULL,
    idempotency_key text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (org_id, factory_project_id, idempotency_key)
);
CREATE INDEX IF NOT EXISTS factory_lane_capacity_grants_scope_idx ON factory_lane_capacity_grants (org_id, factory_project_id, month_start, lane, tier);
CREATE TABLE IF NOT EXISTS factory_lane_capacity_grant_expirations (
    grant_id uuid PRIMARY KEY REFERENCES factory_lane_capacity_grants(id),
    reason text NOT NULL,
    expired_at timestamptz NOT NULL DEFAULT now()
);
