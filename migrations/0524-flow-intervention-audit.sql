ALTER TABLE flow.run ADD COLUMN IF NOT EXISTS intervention_audit_enabled boolean NOT NULL DEFAULT false;
ALTER TABLE flow.run ALTER COLUMN intervention_audit_enabled SET DEFAULT true;

CREATE TABLE IF NOT EXISTS flow.intervention_audit (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    project_id text NOT NULL,
    execution integer NOT NULL CHECK (execution >= 0),
    step text,
    kind text NOT NULL CHECK (kind IN ('release', 'denial', 'answer', 'steering', 'manual retry')),
    actor text NOT NULL,
    system_actor boolean NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS intervention_audit_run ON flow.intervention_audit (project_id, run_id, execution);
