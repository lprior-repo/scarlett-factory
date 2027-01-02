ALTER TABLE scarlett_experiments
    ADD COLUMN IF NOT EXISTS "requestContext" JSONB;
