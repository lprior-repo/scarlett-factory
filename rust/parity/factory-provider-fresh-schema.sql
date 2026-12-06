-- Fresh-create DDL for the four factory initializer tables missing from earlier fragments.
-- Types/nullability and unique indexes follow the pinned @mastra/factory initializer schemas.
CREATE TABLE IF NOT EXISTS public.custom_providers (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    created_by text NOT NULL,
    provider_id text NOT NULL,
    name text NOT NULL,
    url text NOT NULL,
    api_key text,
    auth_scheme text,
    headers text,
    last_check jsonb,
    models jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS custom_providers_org_provider_key
    ON public.custom_providers USING btree (org_id, provider_id);
CREATE TABLE IF NOT EXISTS public.user_custom_providers (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    created_by text NOT NULL,
    provider_id text NOT NULL,
    name text NOT NULL,
    url text NOT NULL,
    api_key text,
    auth_scheme text,
    headers text,
    last_check jsonb,
    models jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    user_id text NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS user_custom_providers_owner_provider_key
    ON public.user_custom_providers USING btree (org_id, user_id, provider_id);
CREATE TABLE IF NOT EXISTS public.user_default_models (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    user_id text NOT NULL,
    model_id text NOT NULL,
    thinking_level text,
    model_packs jsonb,
    default_model_pack_id text,
    updated_at timestamp with time zone NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS user_default_models_org_user_key
    ON public.user_default_models USING btree (org_id, user_id);
CREATE TABLE IF NOT EXISTS public.model_provider_credentials (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    user_id text,
    provider text NOT NULL,
    type text NOT NULL,
    data jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    refresh_failed_at timestamp with time zone
);
CREATE UNIQUE INDEX IF NOT EXISTS model_provider_credentials_user_unique
    ON public.model_provider_credentials USING btree (org_id, user_id, provider)
    WHERE (user_id IS NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS model_provider_credentials_org_unique
    ON public.model_provider_credentials USING btree (org_id, provider)
    WHERE (user_id IS NULL);
