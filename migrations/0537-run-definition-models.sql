ALTER TABLE public.scarlett_api_run_definitions
    ADD COLUMN IF NOT EXISTS models JSONB NOT NULL DEFAULT '[]'::jsonb;
