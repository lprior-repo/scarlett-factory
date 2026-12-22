CREATE TABLE IF NOT EXISTS factory_work_item_attempt_archive (
    pending_start_id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    work_item_generation bigint NOT NULL,
    attempt_ordinal bigint NOT NULL,
    parent text NOT NULL,
    observed_parent text NOT NULL,
    boundary text NOT NULL,
    outcome text NOT NULL,
    terminal_reason text,
    lease_owner text NOT NULL,
    claim_generation bigint NOT NULL,
    effect_history jsonb NOT NULL,
    available_at timestamptz NOT NULL,
    retired_at timestamptz NOT NULL,
    PRIMARY KEY (pending_start_id, work_item_generation, attempt_ordinal),
    CONSTRAINT factory_work_item_attempt_archive_generation_check
        CHECK (work_item_generation > 0 AND attempt_ordinal > 0 AND claim_generation > 0),
    CONSTRAINT factory_work_item_attempt_archive_parent_check
        CHECK (length(parent) BETWEEN 1 AND 512 AND length(observed_parent) BETWEEN 1 AND 512),
    CONSTRAINT factory_work_item_attempt_archive_boundary_check
        CHECK (boundary IN ('seal', 'deliver')),
    CONSTRAINT factory_work_item_attempt_archive_outcome_check
        CHECK (outcome IN ('retrying', 'exhausted-generation', 'exhausted-budget')),
    CONSTRAINT factory_work_item_attempt_archive_reason_check
        CHECK ((outcome = 'retrying' AND terminal_reason IS NULL)
            OR (outcome = 'exhausted-generation' AND terminal_reason = 'generation-exhausted')
            OR (outcome = 'exhausted-budget' AND terminal_reason = 'budget-exhausted'))
);

CREATE INDEX IF NOT EXISTS factory_work_item_attempt_archive_scope_idx
    ON factory_work_item_attempt_archive
       (org_id, factory_project_id, work_item_id, retired_at);
