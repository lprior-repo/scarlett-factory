--
-- PostgreSQL database dump
--


-- Dumped from database version 18.6
-- Dumped by pg_dump version 18.6

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET transaction_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: factory_attention_receipts; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_attention_receipts (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    user_id text NOT NULL,
    kind text NOT NULL,
    source_id text NOT NULL,
    occurrence bigint NOT NULL,
    state text NOT NULL,
    read_at timestamp with time zone NOT NULL,
    archived_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


--
-- Name: factory_board_item_tombstones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_board_item_tombstones (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    deleted_at timestamp with time zone
);


--
-- Name: factory_board_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_board_items (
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
-- Name: factory_board_versions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_board_versions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    version text NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


--
-- Name: factory_deferred_decisions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_deferred_decisions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    evaluation_id text NOT NULL,
    work_item_id text,
    source_key text,
    idempotency_key text NOT NULL,
    causal_chain jsonb NOT NULL,
    actor jsonb,
    decision jsonb NOT NULL,
    status text NOT NULL,
    attempts integer NOT NULL,
    delivery_generation integer DEFAULT 0 NOT NULL,
    failure_occurrence integer DEFAULT 0 NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    last_error text,
    failure_code text,
    approved_at timestamp with time zone,
    approved_by text,
    completed_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


--
-- Name: factory_pending_starts; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_pending_starts (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    binding_id text NOT NULL,
    kickoff_key text NOT NULL,
    message text,
    status text NOT NULL,
    attempts integer NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


--
-- Name: factory_rule_evaluations; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_rule_evaluations (
    id uuid NOT NULL,
    ingress_id text NOT NULL,
    created_at timestamp with time zone NOT NULL
);


--
-- Name: factory_rule_ingress; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_rule_ingress (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    identity text NOT NULL,
    result jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL
);


--
-- Name: factory_run_bindings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_run_bindings (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    role text NOT NULL,
    thread_id text NOT NULL,
    resource_id text NOT NULL,
    session_id text NOT NULL,
    branch text NOT NULL,
    status text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    revoked_at timestamp with time zone,
    stop_requested_at timestamp with time zone
);


--
-- Name: factory_tool_result_cursors; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_tool_result_cursors (
    binding_id text NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    last_message_created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


--
-- Name: factory_work_item_sources; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_work_item_sources (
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
    updated_at timestamp with time zone NOT NULL
);


--
-- Name: factory_work_item_split_locks; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_work_item_split_locks (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL
);


--
-- Name: factory_work_item_split_state; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_work_item_split_state (
    id text NOT NULL,
    legacy_updated_at timestamp with time zone,
    legacy_id text,
    completed_at timestamp with time zone NOT NULL
);


--
-- Name: factory_work_item_subscriptions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_work_item_subscriptions (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    session_id text NOT NULL,
    thread_id text NOT NULL,
    resource_id text NOT NULL,
    user_id text NOT NULL,
    reason text NOT NULL,
    created_at timestamp with time zone NOT NULL
);


--
-- Name: factory_work_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.factory_work_items (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    title text NOT NULL,
    description text,
    parent_work_item_id text,
    revision integer DEFAULT 1 NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


--
-- Name: work_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.work_items (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    board text,
    external_source jsonb,
    source_key text,
    claim_key text,
    parent_work_item_id text,
    title text NOT NULL,
    description text,
    stages jsonb NOT NULL,
    stage_history jsonb NOT NULL,
    sessions jsonb NOT NULL,
    metadata jsonb,
    triage_type text,
    autonomy_armed_at timestamp with time zone,
    plans_preapproved_at timestamp with time zone,
    accepted_at timestamp with time zone,
    comment_count integer DEFAULT 0 NOT NULL,
    feed_activity_at timestamp with time zone,
    revision integer DEFAULT 1 NOT NULL,
    created_by text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);


--
-- Name: factory_attention_receipts factory_attention_receipts_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_attention_receipts
    ADD CONSTRAINT factory_attention_receipts_pkey PRIMARY KEY (id);


--
-- Name: factory_board_item_tombstones factory_board_item_tombstones_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_board_item_tombstones
    ADD CONSTRAINT factory_board_item_tombstones_pkey PRIMARY KEY (id);


--
-- Name: factory_board_items factory_board_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_board_items
    ADD CONSTRAINT factory_board_items_pkey PRIMARY KEY (id);


--
-- Name: factory_board_versions factory_board_versions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_board_versions
    ADD CONSTRAINT factory_board_versions_pkey PRIMARY KEY (id);


--
-- Name: factory_deferred_decisions factory_deferred_decisions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_deferred_decisions
    ADD CONSTRAINT factory_deferred_decisions_pkey PRIMARY KEY (id);


--
-- Name: factory_pending_starts factory_pending_starts_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_pending_starts
    ADD CONSTRAINT factory_pending_starts_pkey PRIMARY KEY (id);


--
-- Name: factory_rule_evaluations factory_rule_evaluations_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_rule_evaluations
    ADD CONSTRAINT factory_rule_evaluations_pkey PRIMARY KEY (id);


--
-- Name: factory_rule_ingress factory_rule_ingress_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_rule_ingress
    ADD CONSTRAINT factory_rule_ingress_pkey PRIMARY KEY (id);


--
-- Name: factory_run_bindings factory_run_bindings_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_run_bindings
    ADD CONSTRAINT factory_run_bindings_pkey PRIMARY KEY (id);


--
-- Name: factory_tool_result_cursors factory_tool_result_cursors_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_tool_result_cursors
    ADD CONSTRAINT factory_tool_result_cursors_pkey PRIMARY KEY (binding_id);


--
-- Name: factory_work_item_sources factory_work_item_sources_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_work_item_sources
    ADD CONSTRAINT factory_work_item_sources_pkey PRIMARY KEY (id);


--
-- Name: factory_work_item_split_locks factory_work_item_split_locks_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_work_item_split_locks
    ADD CONSTRAINT factory_work_item_split_locks_pkey PRIMARY KEY (id);


--
-- Name: factory_work_item_split_state factory_work_item_split_state_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_work_item_split_state
    ADD CONSTRAINT factory_work_item_split_state_pkey PRIMARY KEY (id);


--
-- Name: factory_work_item_subscriptions factory_work_item_subscriptions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_work_item_subscriptions
    ADD CONSTRAINT factory_work_item_subscriptions_pkey PRIMARY KEY (id);


--
-- Name: factory_work_items factory_work_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_work_items
    ADD CONSTRAINT factory_work_items_pkey PRIMARY KEY (id);


--
-- Name: work_items work_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.work_items
    ADD CONSTRAINT work_items_pkey PRIMARY KEY (id);


--
-- Name: factory_attention_receipts_source_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_attention_receipts_source_idx ON public.factory_attention_receipts USING btree (org_id, factory_project_id, kind, source_id, occurrence);


--
-- Name: factory_attention_receipts_user_source_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX factory_attention_receipts_user_source_unique ON public.factory_attention_receipts USING btree (org_id, factory_project_id, user_id, kind, source_id, occurrence);


--
-- Name: factory_attention_receipts_user_state_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_attention_receipts_user_state_idx ON public.factory_attention_receipts USING btree (org_id, factory_project_id, user_id, state);


--
-- Name: factory_board_item_tombstones_project_deleted_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_board_item_tombstones_project_deleted_at_idx ON public.factory_board_item_tombstones USING btree (org_id, factory_project_id, deleted_at);


--
-- Name: factory_board_items_org_project_created_at_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_board_items_org_project_created_at_id_idx ON public.factory_board_items USING btree (org_id, factory_project_id, created_at, id);


--
-- Name: factory_board_items_project_changed_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_board_items_project_changed_at_idx ON public.factory_board_items USING btree (org_id, factory_project_id, changed_at);


--
-- Name: factory_board_items_project_parent_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_board_items_project_parent_idx ON public.factory_board_items USING btree (org_id, factory_project_id, parent_board_item_id);


--
-- Name: factory_board_items_work_item_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX factory_board_items_work_item_unique ON public.factory_board_items USING btree (work_item_id);


--
-- Name: factory_board_versions_scope_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX factory_board_versions_scope_unique ON public.factory_board_versions USING btree (org_id, factory_project_id);


--
-- Name: factory_deferred_decisions_claim_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_deferred_decisions_claim_idx ON public.factory_deferred_decisions USING btree (status, created_at);


--
-- Name: factory_deferred_decisions_tenant_evaluation_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_deferred_decisions_tenant_evaluation_idx ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, evaluation_id);


--
-- Name: factory_deferred_decisions_tenant_key_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX factory_deferred_decisions_tenant_key_unique ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, idempotency_key);


--
-- Name: factory_deferred_decisions_tenant_status_created_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_deferred_decisions_tenant_status_created_idx ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, status, created_at, id);


--
-- Name: factory_deferred_decisions_tenant_status_failed_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_deferred_decisions_tenant_status_failed_idx ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, status, updated_at, id);


--
-- Name: factory_deferred_decisions_tenant_work_item_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_deferred_decisions_tenant_work_item_idx ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, work_item_id, created_at);


--
-- Name: factory_pending_starts_claim_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_pending_starts_claim_idx ON public.factory_pending_starts USING btree (status, created_at);


--
-- Name: factory_pending_starts_tenant_kickoff_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX factory_pending_starts_tenant_kickoff_unique ON public.factory_pending_starts USING btree (org_id, factory_project_id, kickoff_key);


--
-- Name: factory_rule_evaluations_ingress_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_rule_evaluations_ingress_idx ON public.factory_rule_evaluations USING btree (ingress_id);


--
-- Name: factory_rule_ingress_tenant_identity_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX factory_rule_ingress_tenant_identity_unique ON public.factory_rule_ingress USING btree (org_id, factory_project_id, identity);


--
-- Name: factory_run_bindings_org_session_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_run_bindings_org_session_idx ON public.factory_run_bindings USING btree (org_id, session_id);


--
-- Name: factory_run_bindings_org_thread_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_run_bindings_org_thread_idx ON public.factory_run_bindings USING btree (org_id, thread_id, resource_id, session_id);


--
-- Name: factory_run_bindings_session_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_run_bindings_session_idx ON public.factory_run_bindings USING btree (factory_project_id, thread_id, resource_id, session_id);


--
-- Name: factory_run_bindings_status_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_run_bindings_status_idx ON public.factory_run_bindings USING btree (status);


--
-- Name: factory_work_item_sources_project_provider_external_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX factory_work_item_sources_project_provider_external_unique ON public.factory_work_item_sources USING btree (org_id, factory_project_id, provider, external_id);


--
-- Name: factory_work_item_sources_source_key_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_work_item_sources_source_key_idx ON public.factory_work_item_sources USING btree (source_key);


--
-- Name: factory_work_item_sources_work_item_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_work_item_sources_work_item_idx ON public.factory_work_item_sources USING btree (work_item_id);


--
-- Name: factory_work_item_subscriptions_item_session_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX factory_work_item_subscriptions_item_session_unique ON public.factory_work_item_subscriptions USING btree (work_item_id, session_id);


--
-- Name: factory_work_item_subscriptions_session_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_work_item_subscriptions_session_idx ON public.factory_work_item_subscriptions USING btree (org_id, factory_project_id, session_id);


--
-- Name: factory_work_items_org_project_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_work_items_org_project_idx ON public.factory_work_items USING btree (org_id, factory_project_id);


--
-- Name: work_items_org_claim_key_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX work_items_org_claim_key_unique ON public.work_items USING btree (org_id, claim_key);


--
-- Name: work_items_org_project_created_at_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX work_items_org_project_created_at_id_idx ON public.work_items USING btree (org_id, factory_project_id, created_at, id);


--
-- Name: work_items_project_parent_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX work_items_project_parent_idx ON public.work_items USING btree (org_id, factory_project_id, parent_work_item_id);


--
-- Name: work_items_project_source_key_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX work_items_project_source_key_unique ON public.work_items USING btree (factory_project_id, source_key);


--
-- Name: work_items_source_key_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX work_items_source_key_idx ON public.work_items USING btree (source_key);


--
-- Name: work_items_updated_at_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX work_items_updated_at_id_idx ON public.work_items USING btree (updated_at, id);


--
-- PostgreSQL database dump complete
--


