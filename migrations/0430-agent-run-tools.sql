ALTER TABLE scarlett_api_credentials
    ADD COLUMN IF NOT EXISTS sandbox_inventory boolean NOT NULL DEFAULT false;
