ALTER TABLE public.factory_contract_submissions
    ADD COLUMN IF NOT EXISTS author_tier text CHECK (author_tier IN ('smart','owner')),
    ADD COLUMN IF NOT EXISTS author_provider text,
    ADD COLUMN IF NOT EXISTS author_model text;
