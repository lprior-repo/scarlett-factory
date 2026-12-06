-- Fresh-schema DDL for Factory projects, runs, repositories, sandbox envs, and skill overrides.
-- Static schema only; no upgrade/backfill, data migration, or init-time behavior.

CREATE TABLE IF NOT EXISTS factory_open_run_imports (
    kickoff_id text NOT NULL,
    imported_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_open_runs (
    kickoff_id text NOT NULL,
    binding_id text NOT NULL,
    role text NOT NULL,
    started_by text NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    work_item_name text,
    session_id text NOT NULL,
    thread_id text NOT NULL,
    branch text NOT NULL,
    owner_id text,
    heartbeat_at bigint,
    started_at bigint,
    end_reason text,
    ended_at bigint,
    closed_at bigint,
    created_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_project_repositories (
    id uuid NOT NULL,
    connection_id text NOT NULL,
    repository_id text NOT NULL,
    branch text,
    setup_command text,
    teardown_command text,
    "position" integer DEFAULT 0 NOT NULL,
    in_environment boolean DEFAULT true NOT NULL,
    last_build_status text DEFAULT 'unbuilt'::text NOT NULL,
    last_build_error text,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_project_source_control_connections (
    id uuid NOT NULL,
    factory_project_id text CONSTRAINT factory_project_source_control_conn_factory_project_id_not_null NOT NULL,
    integration_id text CONSTRAINT factory_project_source_control_connecti_integration_id_not_null NOT NULL,
    installation_id text CONSTRAINT factory_project_source_control_connect_installation_id_not_null NOT NULL,
    created_by_user_id text CONSTRAINT factory_project_source_control_conn_created_by_user_id_not_null NOT NULL,
    created_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_projects (
    id uuid NOT NULL,
    org_id text NOT NULL,
    created_by text NOT NULL,
    name text NOT NULL,
    description text,
    default_model_id text,
    model_scope text DEFAULT 'hybrid'::text NOT NULL,
    default_thinking_level text DEFAULT 'medium'::text NOT NULL,
    model_packs jsonb,
    default_model_pack_id text,
    auto_run_enabled boolean DEFAULT false NOT NULL,
    sandbox_working_directory text,
    sandbox_settings jsonb,
    workspace_setup_command text,
    active_template_id text,
    active_template_heads jsonb,
    last_build_id text,
    last_build_heads jsonb,
    last_build_inputs text,
    last_build_attempted_at timestamp with time zone,
    last_push_build_at timestamp with time zone,
    build_start_uncertain boolean DEFAULT false NOT NULL,
    build_start_uncertain_since timestamp with time zone,
    build_start_claim text,
    build_start_claim_expires_at timestamp with time zone,
    build_on_push_enabled boolean DEFAULT false NOT NULL,
    build_push_debounce_minutes integer DEFAULT 30 NOT NULL,
    self_review_enabled boolean DEFAULT false NOT NULL,
    environment_backfilled_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_sandbox_env_revisions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    project_id text NOT NULL,
    revision text NOT NULL,
    build_revision text NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_sandbox_envs (
    id uuid NOT NULL,
    org_id text NOT NULL,
    project_id text NOT NULL,
    name text NOT NULL,
    value text NOT NULL,
    applies_to text NOT NULL,
    created_by text NOT NULL,
    updated_by text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_skill_override_revisions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    revision integer DEFAULT 0 NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_skill_overrides (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    skill_name text NOT NULL,
    content text NOT NULL,
    base_hash text NOT NULL,
    kind text DEFAULT 'edit'::text NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_open_run_imports_pkey'
    ) THEN
        ALTER TABLE ONLY factory_open_run_imports ADD CONSTRAINT factory_open_run_imports_pkey PRIMARY KEY (kickoff_id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_open_runs_pkey'
    ) THEN
        ALTER TABLE ONLY factory_open_runs ADD CONSTRAINT factory_open_runs_pkey PRIMARY KEY (kickoff_id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_project_repositories_pkey'
    ) THEN
        ALTER TABLE ONLY factory_project_repositories ADD CONSTRAINT factory_project_repositories_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_project_source_control_connections_pkey'
    ) THEN
        ALTER TABLE ONLY factory_project_source_control_connections ADD CONSTRAINT factory_project_source_control_connections_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_projects_pkey'
    ) THEN
        ALTER TABLE ONLY factory_projects ADD CONSTRAINT factory_projects_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_sandbox_env_revisions_pkey'
    ) THEN
        ALTER TABLE ONLY factory_sandbox_env_revisions ADD CONSTRAINT factory_sandbox_env_revisions_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_sandbox_envs_pkey'
    ) THEN
        ALTER TABLE ONLY factory_sandbox_envs ADD CONSTRAINT factory_sandbox_envs_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_skill_override_revisions_pkey'
    ) THEN
        ALTER TABLE ONLY factory_skill_override_revisions ADD CONSTRAINT factory_skill_override_revisions_pkey PRIMARY KEY (id);
    END IF;
END $$;

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_skill_overrides_pkey'
    ) THEN
        ALTER TABLE ONLY factory_skill_overrides ADD CONSTRAINT factory_skill_overrides_pkey PRIMARY KEY (id);
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS factory_open_runs_thread ON factory_open_runs USING btree (thread_id);

CREATE INDEX IF NOT EXISTS factory_project_repositories_connection_idx ON factory_project_repositories USING btree (connection_id);

CREATE UNIQUE INDEX IF NOT EXISTS factory_project_repositories_connection_repository_unique ON factory_project_repositories USING btree (connection_id, repository_id);

CREATE INDEX IF NOT EXISTS factory_project_source_control_connections_project_idx ON factory_project_source_control_connections USING btree (factory_project_id);

CREATE UNIQUE INDEX IF NOT EXISTS factory_project_source_control_connections_project_integration_ ON factory_project_source_control_connections USING btree (factory_project_id, integration_id, installation_id);

CREATE INDEX IF NOT EXISTS factory_projects_org_updated_at_idx ON factory_projects USING btree (org_id, updated_at);

CREATE UNIQUE INDEX IF NOT EXISTS factory_sandbox_env_revisions_org_project_key ON factory_sandbox_env_revisions USING btree (org_id, project_id);

CREATE UNIQUE INDEX IF NOT EXISTS factory_sandbox_envs_org_project_name_key ON factory_sandbox_envs USING btree (org_id, project_id, name);

CREATE UNIQUE INDEX IF NOT EXISTS factory_skill_override_revisions_scope_key ON factory_skill_override_revisions USING btree (org_id, factory_project_id);

CREATE UNIQUE INDEX IF NOT EXISTS factory_skill_overrides_scope_key ON factory_skill_overrides USING btree (org_id, factory_project_id, skill_name);

