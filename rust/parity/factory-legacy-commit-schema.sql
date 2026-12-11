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
-- Name: factory_deferred_decisions factory_deferred_decisions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.factory_deferred_decisions
    ADD CONSTRAINT factory_deferred_decisions_pkey PRIMARY KEY (id);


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
-- Name: factory_rule_evaluations_ingress_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX factory_rule_evaluations_ingress_idx ON public.factory_rule_evaluations USING btree (ingress_id);


--
-- Name: factory_rule_ingress_tenant_identity_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX factory_rule_ingress_tenant_identity_unique ON public.factory_rule_ingress USING btree (org_id, factory_project_id, identity);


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


