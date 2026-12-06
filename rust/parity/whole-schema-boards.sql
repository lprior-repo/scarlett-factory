--
-- PostgreSQL database dump
--


-- Dumped from database version 18.6
-- Dumped by pg_dump version 18.6




--
-- Name: factory_board_definition_versions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE IF NOT EXISTS public.factory_board_definition_versions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    version text NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    seeded_boards jsonb,
    applied_migrations jsonb
);


--
-- Name: factory_board_item_tombstones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE IF NOT EXISTS public.factory_board_item_tombstones (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    deleted_at timestamp with time zone
);


--
-- Name: factory_board_items; Type: TABLE; Schema: public; Owner: -
--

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


--
-- Name: factory_board_phases; Type: TABLE; Schema: public; Owner: -
--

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


--
-- Name: factory_board_versions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE IF NOT EXISTS public.factory_board_versions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    version text NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


--
-- Name: factory_boards; Type: TABLE; Schema: public; Owner: -
--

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


--
-- Name: factory_board_definition_versions factory_board_definition_versions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_definition_versions_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_definition_versions ADD CONSTRAINT factory_board_definition_versions_pkey PRIMARY KEY (id);
    END IF;
END $$;


--
-- Name: factory_board_item_tombstones factory_board_item_tombstones_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_item_tombstones_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_item_tombstones ADD CONSTRAINT factory_board_item_tombstones_pkey PRIMARY KEY (id);
    END IF;
END $$;


--
-- Name: factory_board_items factory_board_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_items_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_items ADD CONSTRAINT factory_board_items_pkey PRIMARY KEY (id);
    END IF;
END $$;


--
-- Name: factory_board_phases factory_board_phases_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_phases_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_phases ADD CONSTRAINT factory_board_phases_pkey PRIMARY KEY (id);
    END IF;
END $$;


--
-- Name: factory_board_versions factory_board_versions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_board_versions_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_board_versions ADD CONSTRAINT factory_board_versions_pkey PRIMARY KEY (id);
    END IF;
END $$;


--
-- Name: factory_boards factory_boards_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_boards_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_boards ADD CONSTRAINT factory_boards_pkey PRIMARY KEY (id);
    END IF;
END $$;


--
-- Name: factory_board_definition_versions_project; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX IF NOT EXISTS factory_board_definition_versions_project ON public.factory_board_definition_versions USING btree (org_id, factory_project_id);


--
-- Name: factory_board_item_tombstones_project_deleted_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX IF NOT EXISTS factory_board_item_tombstones_project_deleted_at_idx ON public.factory_board_item_tombstones USING btree (org_id, factory_project_id, deleted_at);


--
-- Name: factory_board_items_org_project_created_at_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX IF NOT EXISTS factory_board_items_org_project_created_at_id_idx ON public.factory_board_items USING btree (org_id, factory_project_id, created_at, id);


--
-- Name: factory_board_items_project_changed_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX IF NOT EXISTS factory_board_items_project_changed_at_idx ON public.factory_board_items USING btree (org_id, factory_project_id, changed_at);


--
-- Name: factory_board_items_project_parent_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX IF NOT EXISTS factory_board_items_project_parent_idx ON public.factory_board_items USING btree (org_id, factory_project_id, parent_board_item_id);


--
-- Name: factory_board_items_work_item_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX IF NOT EXISTS factory_board_items_work_item_unique ON public.factory_board_items USING btree (work_item_id);


--
-- Name: factory_board_phases_project; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX IF NOT EXISTS factory_board_phases_project ON public.factory_board_phases USING btree (org_id, factory_project_id);


--
-- Name: factory_board_phases_project_board_phase; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX IF NOT EXISTS factory_board_phases_project_board_phase ON public.factory_board_phases USING btree (org_id, factory_project_id, board_key, phase_key);


--
-- Name: factory_board_versions_scope_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX IF NOT EXISTS factory_board_versions_scope_unique ON public.factory_board_versions USING btree (org_id, factory_project_id);


--
-- Name: factory_boards_project; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX IF NOT EXISTS factory_boards_project ON public.factory_boards USING btree (org_id, factory_project_id);


--
-- Name: factory_boards_project_key; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX IF NOT EXISTS factory_boards_project_key ON public.factory_boards USING btree (org_id, factory_project_id, board_key);


--
-- PostgreSQL database dump complete
--


