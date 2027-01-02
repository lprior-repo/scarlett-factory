ALTER TABLE public.scarlett_tool_provider_connections
    ADD COLUMN IF NOT EXISTS revoking boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS revoke_after timestamptz;

UPDATE public.scarlett_tool_provider_connections SET revoke_after = now()
    WHERE revoking AND revoke_after IS NULL;

CREATE INDEX IF NOT EXISTS scarlett_tool_provider_revocations_due
    ON public.scarlett_tool_provider_connections (revoke_after, "authorId", "connectionId")
    WHERE "providerId" = 'composio' AND revoking;
