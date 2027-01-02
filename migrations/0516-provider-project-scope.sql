ALTER TABLE IF EXISTS public.scarlett_tool_provider_connections
    ADD COLUMN IF NOT EXISTS org_id text,
    ADD COLUMN IF NOT EXISTS project_id uuid;

CREATE INDEX IF NOT EXISTS scarlett_provider_connection_project_idx
    ON public.scarlett_tool_provider_connections (org_id, project_id, "providerId", "connectionId");
