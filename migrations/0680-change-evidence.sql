CREATE TABLE IF NOT EXISTS public.factory_change_reviews (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    card_id text NOT NULL,
    parent_card_id text,
    card_revision integer NOT NULL,
    binding_id text NOT NULL,
    head text NOT NULL CHECK (head ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
    contract_version integer CHECK (contract_version > 0),
    self_review boolean NOT NULL,
    verdict text NOT NULL CHECK (verdict IN ('approve', 'request changes')),
    findings text CHECK (length(findings) <= 20000),
    rubric jsonb NOT NULL,
    acceptance_tests jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, factory_project_id, card_id, card_revision)
);
CREATE INDEX IF NOT EXISTS factory_change_reviews_head_idx
    ON public.factory_change_reviews (org_id, factory_project_id, head, contract_version, created_at DESC);
ALTER TABLE public.factory_verification_rejections
    ADD COLUMN IF NOT EXISTS diagnostic_digest text CHECK (diagnostic_digest ~ '^[a-f0-9]{64}$');
CREATE INDEX IF NOT EXISTS factory_rejection_investigation_idx
    ON public.factory_verification_rejections (task_id, tree, code, diagnostic_digest, generation DESC);
CREATE INDEX IF NOT EXISTS factory_publication_evidence_idx
    ON public.factory_publication_receipts (org_id, factory_project_id, created_at DESC, run_id);
