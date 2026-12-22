CREATE TABLE IF NOT EXISTS public.factory_work_item_sources (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    provider text NOT NULL,
    integration_id text NOT NULL,
    source_type text NOT NULL,
    workspace_id text,
    external_id text NOT NULL,
    source_key text,
    url text,
    key text,
    state text,
    labels jsonb NOT NULL,
    author text,
    metadata jsonb,
    role text,
    revision integer DEFAULT 1 NOT NULL,
    synced_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    CONSTRAINT factory_work_item_sources_pkey PRIMARY KEY (id)
);

CREATE TABLE IF NOT EXISTS public.factory_work_item_split_locks (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    CONSTRAINT factory_work_item_split_locks_pkey PRIMARY KEY (id)
);

CREATE TABLE IF NOT EXISTS public.factory_work_item_subscriptions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    session_id text NOT NULL,
    thread_id text NOT NULL,
    resource_id text NOT NULL,
    user_id text NOT NULL,
    reason text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    CONSTRAINT factory_work_item_subscriptions_pkey PRIMARY KEY (id)
);

CREATE TABLE IF NOT EXISTS public.factory_work_items (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    title text NOT NULL,
    description text,
    parent_work_item_id text,
    revision integer DEFAULT 1 NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    CONSTRAINT factory_work_items_pkey PRIMARY KEY (id)
);

CREATE UNIQUE INDEX IF NOT EXISTS factory_work_item_sources_project_provider_external_unique
    ON public.factory_work_item_sources USING btree (org_id, factory_project_id, provider, external_id);
CREATE INDEX IF NOT EXISTS factory_work_item_sources_source_key_idx
    ON public.factory_work_item_sources USING btree (source_key);
CREATE INDEX IF NOT EXISTS factory_work_item_sources_work_item_idx
    ON public.factory_work_item_sources USING btree (work_item_id);
CREATE UNIQUE INDEX IF NOT EXISTS factory_work_item_subscriptions_item_session_unique
    ON public.factory_work_item_subscriptions USING btree (work_item_id, session_id);
CREATE INDEX IF NOT EXISTS factory_work_item_subscriptions_session_idx
    ON public.factory_work_item_subscriptions USING btree (org_id, factory_project_id, session_id);
CREATE INDEX IF NOT EXISTS factory_work_items_org_project_idx
    ON public.factory_work_items USING btree (org_id, factory_project_id);
