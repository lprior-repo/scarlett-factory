CREATE TABLE IF NOT EXISTS public.factory_board_definition_versions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    version text NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    seeded_boards jsonb,
    applied_migrations jsonb
);


CREATE TABLE IF NOT EXISTS public.factory_board_item_tombstones (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    deleted_at timestamp with time zone
);


CREATE TABLE IF NOT EXISTS public.factory_board_items (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    triage_type text,
    accepted_at timestamp with time zone,
    autonomy_armed_at timestamp with time zone,
    plans_preapproved_at timestamp with time zone,
    board text,
    parent_board_item_id text,
    stages jsonb NOT NULL,
    stage_history jsonb NOT NULL,
    sessions jsonb NOT NULL,
    metadata jsonb,
    revision integer DEFAULT 1 NOT NULL,
    created_by text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    migrated_from_updated_at timestamp with time zone,
    migrated_from_hash text,
    changed_at timestamp with time zone
);


CREATE TABLE IF NOT EXISTS public.factory_board_phases (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    board_key text NOT NULL,
    phase_key text NOT NULL,
    "position" integer NOT NULL,
    name text NOT NULL,
    description text,
    kind text NOT NULL,
    runner jsonb,
    next_phases jsonb,
    auto_start boolean DEFAULT false NOT NULL,
    auto_start_when jsonb,
    exit_tool jsonb,
    tools jsonb,
    outcomes jsonb
);


CREATE TABLE IF NOT EXISTS public.factory_board_versions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    version text NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


CREATE TABLE IF NOT EXISTS public.factory_boards (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    board_key text NOT NULL,
    name text NOT NULL,
    description text,
    "position" integer NOT NULL,
    revision integer NOT NULL,
    created_by text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_definition_versions_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_definition_versions ADD CONSTRAINT factory_board_definition_versions_pkey PRIMARY KEY (id);
    END IF;
END $$;


DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_item_tombstones_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_item_tombstones ADD CONSTRAINT factory_board_item_tombstones_pkey PRIMARY KEY (id);
    END IF;
END $$;


DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_items_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_items ADD CONSTRAINT factory_board_items_pkey PRIMARY KEY (id);
    END IF;
END $$;


DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_phases_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_phases ADD CONSTRAINT factory_board_phases_pkey PRIMARY KEY (id);
    END IF;
END $$;


DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_versions_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_versions ADD CONSTRAINT factory_board_versions_pkey PRIMARY KEY (id);
    END IF;
END $$;


DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_boards_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_boards ADD CONSTRAINT factory_boards_pkey PRIMARY KEY (id);
    END IF;
END $$;


CREATE UNIQUE INDEX IF NOT EXISTS factory_board_definition_versions_project ON public.factory_board_definition_versions USING btree (org_id, factory_project_id);


CREATE INDEX IF NOT EXISTS factory_board_item_tombstones_project_deleted_at_idx ON public.factory_board_item_tombstones USING btree (org_id, factory_project_id, deleted_at);


CREATE INDEX IF NOT EXISTS factory_board_items_org_project_created_at_id_idx ON public.factory_board_items USING btree (org_id, factory_project_id, created_at, id);


CREATE INDEX IF NOT EXISTS factory_board_items_project_changed_at_idx ON public.factory_board_items USING btree (org_id, factory_project_id, changed_at);


CREATE INDEX IF NOT EXISTS factory_board_items_project_parent_idx ON public.factory_board_items USING btree (org_id, factory_project_id, parent_board_item_id);


CREATE UNIQUE INDEX IF NOT EXISTS factory_board_items_work_item_unique ON public.factory_board_items USING btree (work_item_id);


CREATE INDEX IF NOT EXISTS factory_board_phases_project ON public.factory_board_phases USING btree (org_id, factory_project_id);


CREATE UNIQUE INDEX IF NOT EXISTS factory_board_phases_project_board_phase ON public.factory_board_phases USING btree (org_id, factory_project_id, board_key, phase_key);


CREATE UNIQUE INDEX IF NOT EXISTS factory_board_versions_scope_unique ON public.factory_board_versions USING btree (org_id, factory_project_id);


CREATE INDEX IF NOT EXISTS factory_boards_project ON public.factory_boards USING btree (org_id, factory_project_id);


CREATE UNIQUE INDEX IF NOT EXISTS factory_boards_project_key ON public.factory_boards USING btree (org_id, factory_project_id, board_key);
