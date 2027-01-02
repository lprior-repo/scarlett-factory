CREATE TABLE IF NOT EXISTS public.factory_clause_scope_evidence (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    version integer NOT NULL CHECK (version > 0),
    clause integer NOT NULL CHECK (clause BETWEEN 1 AND 256),
    run_id text NOT NULL,
    revision text NOT NULL CHECK (revision ~ '^[a-f0-9]{40}$'),
    recorded_by text NOT NULL,
    record jsonb NOT NULL CHECK (jsonb_typeof(record)='object'),
    sequence bigint GENERATED ALWAYS AS IDENTITY,
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id,factory_project_id,work_item_id,version,run_id,revision,clause,sequence)
);
CREATE INDEX IF NOT EXISTS factory_contract_trace_page ON public.factory_clause_contracts
    (org_id,factory_project_id,work_item_id) WHERE state='accepted';
