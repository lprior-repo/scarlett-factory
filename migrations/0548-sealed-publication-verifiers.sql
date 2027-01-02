ALTER TABLE IF EXISTS public.factory_publication_receipts
    ADD COLUMN IF NOT EXISTS verifier_enrollment uuid;

ALTER TABLE flow.effect_receipt
    ADD COLUMN IF NOT EXISTS verifier_enrollment uuid;
