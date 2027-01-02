CREATE TABLE IF NOT EXISTS public.factory_clause_contracts (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    version integer NOT NULL CHECK (version > 0),
    state text NOT NULL CHECK (state IN ('draft', 'accepted', 'superseded')),
    clauses jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, factory_project_id, work_item_id, version)
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_clause_contracts_one_accepted
    ON public.factory_clause_contracts (org_id, factory_project_id, work_item_id)
    WHERE state = 'accepted';
