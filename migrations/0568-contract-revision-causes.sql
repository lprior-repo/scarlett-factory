ALTER TABLE public.factory_clause_contracts
    ADD COLUMN IF NOT EXISTS revision_cause text;
ALTER TABLE public.factory_clause_contracts
    DROP CONSTRAINT IF EXISTS factory_clause_contracts_revision_cause_check;
ALTER TABLE public.factory_clause_contracts
    ADD CONSTRAINT factory_clause_contracts_revision_cause_check
    CHECK (revision_cause IS NULL OR revision_cause = 'contract_wrong');
