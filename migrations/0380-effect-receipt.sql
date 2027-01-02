CREATE TABLE IF NOT EXISTS flow.effect_receipt (
    run_id uuid NOT NULL,
    execution integer NOT NULL,
    firing bigint NOT NULL,
    attempt integer NOT NULL,
    claim_no bigint NOT NULL CHECK (claim_no > 0),
    org_id text NOT NULL,
    project_id text NOT NULL,
    repository_id text,
    remote text NOT NULL CHECK (remote <> ''),
    target text NOT NULL CHECK (target <> ''),
    revision text NOT NULL CHECK (revision ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
    parent text CONSTRAINT effect_receipt_parent_format
        CHECK (parent IS NULL OR parent ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
    objects bytea CONSTRAINT effect_receipt_objects_size
        CHECK (octet_length(objects) <= 67108864),
    sealed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    checked_at timestamptz,
    outcome bytea CHECK (octet_length(outcome) <= 262144),
    PRIMARY KEY (run_id, execution, firing, attempt, claim_no),
    FOREIGN KEY (run_id, execution, firing, attempt)
        REFERENCES flow.step (run_id, execution, firing, attempt) ON DELETE CASCADE
);

ALTER TABLE flow.effect_receipt ADD COLUMN IF NOT EXISTS parent text;

ALTER TABLE flow.effect_receipt ADD COLUMN IF NOT EXISTS objects bytea;
