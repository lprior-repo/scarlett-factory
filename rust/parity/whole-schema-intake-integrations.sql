CREATE TABLE IF NOT EXISTS public.intake_data_migrations (
    name text NOT NULL,
    completed_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.intake_org_settings (
    id uuid NOT NULL,
    org_id text NOT NULL,
    config jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.intake_source_subscriptions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    integration_id text NOT NULL,
    source_id text NOT NULL,
    factory_project_id text NOT NULL,
    labels jsonb,
    created_by_user_id text,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.integration_connections (
    id uuid NOT NULL,
    integration_id text NOT NULL,
    org_id text NOT NULL,
    user_id text,
    data jsonb NOT NULL,
    metadata jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.integration_settings (
    id uuid NOT NULL,
    integration_id text NOT NULL,
    org_id text NOT NULL,
    user_id text NOT NULL,
    config jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.integration_subscriptions (
    id uuid NOT NULL,
    integration_id text NOT NULL,
    org_id text NOT NULL,
    target_key text NOT NULL,
    session_id text,
    resource_id text,
    thread_id text,
    status text NOT NULL,
    data jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.memory_settings (
    id uuid NOT NULL,
    org_id text NOT NULL,
    user_id text NOT NULL,
    observer_model_id text,
    reflector_model_id text,
    observation_threshold integer,
    reflection_threshold integer,
    observe_attachments jsonb,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.queue_health_settings (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    config jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.voice_settings (
    id uuid NOT NULL,
    org_id text NOT NULL,
    user_id text NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.source_control_installations (
    id uuid NOT NULL,
    integration_id text NOT NULL,
    org_id text NOT NULL,
    connected_by_user_id text NOT NULL,
    external_id text NOT NULL,
    account_name text,
    account_type text,
    provider_metadata jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.source_control_repositories (
    id uuid NOT NULL,
    installation_id text NOT NULL,
    external_id text NOT NULL,
    slug text NOT NULL,
    default_branch text DEFAULT 'main'::text NOT NULL,
    provider_metadata jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.source_control_session_repositories (
    id uuid NOT NULL,
    session_id text NOT NULL,
    project_repository_id text CONSTRAINT source_control_session_repositor_project_repository_id_not_null NOT NULL,
    branch text NOT NULL,
    change_request_id text,
    change_request_url text,
    pushed_at timestamp with time zone NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.source_control_sessions (
    id uuid NOT NULL,
    session_id text NOT NULL,
    project_repository_id text NOT NULL,
    factory_project_id text,
    org_id text NOT NULL,
    user_id text NOT NULL,
    branch text NOT NULL,
    base_branch text NOT NULL,
    title text,
    visibility text,
    origin_session_id text,
    origin_thread_id text,
    origin_muted_at timestamp with time zone,
    sandbox_id text,
    sandbox_workdir text,
    materialized_at timestamp with time zone,
    first_message_at timestamp with time zone,
    first_meaningful_exec_at timestamp with time zone,
    resources_migrated_at timestamp with time zone,
    visibility_checked_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.channel_account_links (
    id uuid NOT NULL,
    platform text NOT NULL,
    external_team_id text NOT NULL,
    external_user_id text NOT NULL,
    org_id text,
    user_id text NOT NULL,
    external_team_name text,
    external_user_name text,
    default_factory_project_id text,
    linked_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.oauth_login_sessions (
    session_id text NOT NULL,
    org_id text NOT NULL,
    user_id text NOT NULL,
    provider text NOT NULL,
    kind text NOT NULL,
    credential_scope text,
    pending jsonb NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    next_poll_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public.audit_events (
    id uuid NOT NULL,
    org_id text NOT NULL,
    actor_id text NOT NULL,
    actor_type text DEFAULT 'human'::text NOT NULL,
    action text NOT NULL,
    targets jsonb NOT NULL,
    metadata jsonb NOT NULL,
    factory_project_id text,
    project_repository_id text,
    context jsonb NOT NULL,
    occurred_at timestamp with time zone NOT NULL
);

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'intake_data_migrations_pkey'
    ) THEN
        ALTER TABLE ONLY public.intake_data_migrations ADD CONSTRAINT intake_data_migrations_pkey PRIMARY KEY (name);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'intake_org_settings_pkey'
    ) THEN
        ALTER TABLE ONLY public.intake_org_settings ADD CONSTRAINT intake_org_settings_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'intake_source_subscriptions_pkey'
    ) THEN
        ALTER TABLE ONLY public.intake_source_subscriptions ADD CONSTRAINT intake_source_subscriptions_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'integration_connections_pkey'
    ) THEN
        ALTER TABLE ONLY public.integration_connections ADD CONSTRAINT integration_connections_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'integration_settings_pkey'
    ) THEN
        ALTER TABLE ONLY public.integration_settings ADD CONSTRAINT integration_settings_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'integration_subscriptions_pkey'
    ) THEN
        ALTER TABLE ONLY public.integration_subscriptions ADD CONSTRAINT integration_subscriptions_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'memory_settings_pkey'
    ) THEN
        ALTER TABLE ONLY public.memory_settings ADD CONSTRAINT memory_settings_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'queue_health_settings_pkey'
    ) THEN
        ALTER TABLE ONLY public.queue_health_settings ADD CONSTRAINT queue_health_settings_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'voice_settings_pkey'
    ) THEN
        ALTER TABLE ONLY public.voice_settings ADD CONSTRAINT voice_settings_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'source_control_installations_pkey'
    ) THEN
        ALTER TABLE ONLY public.source_control_installations ADD CONSTRAINT source_control_installations_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'source_control_repositories_pkey'
    ) THEN
        ALTER TABLE ONLY public.source_control_repositories ADD CONSTRAINT source_control_repositories_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'source_control_session_repositories_pkey'
    ) THEN
        ALTER TABLE ONLY public.source_control_session_repositories ADD CONSTRAINT source_control_session_repositories_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'source_control_sessions_pkey'
    ) THEN
        ALTER TABLE ONLY public.source_control_sessions ADD CONSTRAINT source_control_sessions_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'channel_account_links_pkey'
    ) THEN
        ALTER TABLE ONLY public.channel_account_links ADD CONSTRAINT channel_account_links_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'oauth_login_sessions_pkey'
    ) THEN
        ALTER TABLE ONLY public.oauth_login_sessions ADD CONSTRAINT oauth_login_sessions_pkey PRIMARY KEY (session_id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'audit_events_pkey'
    ) THEN
        ALTER TABLE ONLY public.audit_events ADD CONSTRAINT audit_events_pkey PRIMARY KEY (id);
    END IF;
END $$;

CREATE UNIQUE INDEX IF NOT EXISTS intake_org_settings_org_unique ON public.intake_org_settings USING btree (org_id);

CREATE UNIQUE INDEX IF NOT EXISTS intake_source_subscriptions_org_integration_source_project_uniq ON public.intake_source_subscriptions USING btree (org_id, integration_id, source_id, factory_project_id);

CREATE INDEX IF NOT EXISTS intake_source_subscriptions_project_idx ON public.intake_source_subscriptions USING btree (org_id, factory_project_id);

CREATE UNIQUE INDEX IF NOT EXISTS integration_connections_integration_org_unique ON public.integration_connections USING btree (integration_id, org_id);

CREATE UNIQUE INDEX IF NOT EXISTS integration_settings_integration_org_user_unique ON public.integration_settings USING btree (integration_id, org_id, user_id);

CREATE INDEX IF NOT EXISTS integration_subscriptions_org_idx ON public.integration_subscriptions USING btree (integration_id, org_id);

CREATE INDEX IF NOT EXISTS integration_subscriptions_target_idx ON public.integration_subscriptions USING btree (integration_id, target_key);

CREATE UNIQUE INDEX IF NOT EXISTS memory_settings_org_user_key ON public.memory_settings USING btree (org_id, user_id);

CREATE UNIQUE INDEX IF NOT EXISTS queue_health_settings_org_project_unique ON public.queue_health_settings USING btree (org_id, factory_project_id);

CREATE UNIQUE INDEX IF NOT EXISTS voice_settings_org_user_key ON public.voice_settings USING btree (org_id, user_id);

CREATE UNIQUE INDEX IF NOT EXISTS source_control_installations_integration_org_external_unique ON public.source_control_installations USING btree (integration_id, org_id, external_id);

CREATE UNIQUE INDEX IF NOT EXISTS source_control_repositories_installation_external_unique ON public.source_control_repositories USING btree (installation_id, external_id);

CREATE INDEX IF NOT EXISTS source_control_repositories_installation_slug_idx ON public.source_control_repositories USING btree (installation_id, slug);

CREATE INDEX IF NOT EXISTS source_control_session_repositories_session_idx ON public.source_control_session_repositories USING btree (session_id);

CREATE UNIQUE INDEX IF NOT EXISTS source_control_session_repositories_session_link_unique ON public.source_control_session_repositories USING btree (session_id, project_repository_id);

CREATE INDEX IF NOT EXISTS source_control_sessions_origin_idx ON public.source_control_sessions USING btree (origin_session_id);

CREATE INDEX IF NOT EXISTS source_control_sessions_project_idx ON public.source_control_sessions USING btree (factory_project_id);

CREATE UNIQUE INDEX IF NOT EXISTS source_control_sessions_project_user_branch_unique ON public.source_control_sessions USING btree (factory_project_id, user_id, branch);

CREATE UNIQUE INDEX IF NOT EXISTS source_control_sessions_repository_user_branch_unique ON public.source_control_sessions USING btree (project_repository_id, user_id, branch);

CREATE UNIQUE INDEX IF NOT EXISTS source_control_sessions_session_id_unique ON public.source_control_sessions USING btree (session_id);

CREATE INDEX IF NOT EXISTS channel_account_links_org_linked_at_id_idx ON public.channel_account_links USING btree (org_id, linked_at, id);

CREATE UNIQUE INDEX IF NOT EXISTS channel_account_links_sender_key ON public.channel_account_links USING btree (platform, external_team_id, external_user_id);

CREATE INDEX IF NOT EXISTS audit_events_org_occurred_idx ON public.audit_events USING btree (org_id, occurred_at);

CREATE INDEX IF NOT EXISTS audit_events_org_project_occurred_idx ON public.audit_events USING btree (org_id, factory_project_id, occurred_at);
