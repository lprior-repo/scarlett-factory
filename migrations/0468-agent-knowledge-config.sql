ALTER TABLE scarlett_agent_versions ADD COLUMN IF NOT EXISTS knowledge JSONB;
ALTER TABLE scarlett_agent_versions ADD COLUMN IF NOT EXISTS scopes JSONB;
