ALTER TABLE public.scarlett_mcp_clients
    ADD COLUMN IF NOT EXISTS "organizationId" text,
    ADD COLUMN IF NOT EXISTS "projectId" text;
ALTER TABLE public.scarlett_prompt_blocks
    ADD COLUMN IF NOT EXISTS "organizationId" text,
    ADD COLUMN IF NOT EXISTS "projectId" text;

DO $$
BEGIN
    IF to_regclass('public.idx_mcp_client_versions_client_version') IS NULL THEN
        IF EXISTS (
            SELECT 1 FROM public.scarlett_mcp_client_versions
            GROUP BY "mcpClientId", "versionNumber" HAVING count(*) > 1
        ) THEN
            RAISE WARNING 'scarlett_mcp_client_versions has duplicate version numbers; the unique index was not created';
        ELSE
            CREATE UNIQUE INDEX idx_mcp_client_versions_client_version
                ON public.scarlett_mcp_client_versions ("mcpClientId", "versionNumber");
        END IF;
    END IF;
END
$$;
