CREATE TABLE IF NOT EXISTS public.factory_protected_gate_freezes (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    version integer NOT NULL CHECK (version > 0),
    gate_digest text NOT NULL,
    gate_config jsonb NOT NULL,
    protected_paths text[] NOT NULL,
    signoff_principal text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id,factory_project_id,work_item_id,version)
);
CREATE INDEX IF NOT EXISTS factory_protected_gate_freezes_digest_idx
    ON public.factory_protected_gate_freezes (org_id,factory_project_id,work_item_id,gate_digest);