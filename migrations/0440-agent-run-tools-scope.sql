ALTER TABLE scarlett_api_credentials
    ADD COLUMN IF NOT EXISTS run_tools boolean NOT NULL DEFAULT false;

ALTER TABLE scarlett_api_credentials
    DROP CONSTRAINT IF EXISTS scarlett_api_credentials_run_tools_kind;

ALTER TABLE scarlett_api_credentials
    ADD CONSTRAINT scarlett_api_credentials_run_tools_kind
    CHECK (kind = 'worker' OR run_tools = false);
