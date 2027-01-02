ALTER TABLE factory_run_bindings ADD COLUMN IF NOT EXISTS locked_contract jsonb;
ALTER TABLE factory_clause_contracts ADD COLUMN IF NOT EXISTS approved_test_changes jsonb NOT NULL DEFAULT '[]'::jsonb;
ALTER TABLE factory_pending_starts ADD COLUMN IF NOT EXISTS verification_repository text;
ALTER TABLE factory_pending_starts ADD COLUMN IF NOT EXISTS verification_base text;
