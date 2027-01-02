-- Database schema written by the server at commit 42db5275, the last one before
-- the agent_api_* tables became scarlett_*. Verbatim DDL from the sources named
-- below. Historical fixture for upgrade-tests.rs: never edit it to match new code.

-- migrations/whole-schema-agent-api.sql
CREATE TABLE IF NOT EXISTS public.agent_api_mcp_clients (
    id text PRIMARY KEY NOT NULL,
    status text NOT NULL,
    "activeVersionId" text,
    "authorId" text,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW(),
    "updatedAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE TABLE IF NOT EXISTS public.agent_api_mcp_client_versions (
    id text PRIMARY KEY NOT NULL,
    "mcpClientId" text NOT NULL,
    "versionNumber" integer NOT NULL,
    name text NOT NULL,
    description text,
    servers jsonb NOT NULL,
    "changedFields" jsonb,
    "changeMessage" text,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE UNIQUE INDEX IF NOT EXISTS "idx_mcp_client_versions_client_version"
    ON public.agent_api_mcp_client_versions ("mcpClientId", "versionNumber");
CREATE TABLE IF NOT EXISTS public.agent_api_mcp_servers (
    id text PRIMARY KEY NOT NULL,
    status text NOT NULL,
    "activeVersionId" text,
    "authorId" text,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW(),
    "updatedAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE TABLE IF NOT EXISTS public.agent_api_mcp_server_versions (
    id text PRIMARY KEY NOT NULL,
    "mcpServerId" text NOT NULL,
    "versionNumber" integer NOT NULL,
    name text NOT NULL,
    version text NOT NULL,
    description text,
    instructions text,
    repository jsonb,
    "releaseDate" text,
    "isLatest" boolean,
    "packageCanonical" text,
    tools jsonb,
    agents jsonb,
    workflows jsonb,
    "changedFields" jsonb,
    "changeMessage" text,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE UNIQUE INDEX IF NOT EXISTS "idx_mcp_server_versions_server_version"
    ON public.agent_api_mcp_server_versions ("mcpServerId", "versionNumber");
CREATE TABLE IF NOT EXISTS factory_intake_routes (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    name text NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    "position" integer NOT NULL,
    when_condition jsonb,
    board_key text NOT NULL,
    phase_key text,
    on_events jsonb,
    join_closed_issue boolean,
    opened_files_pull_requests boolean,
    outsider_pull_requests_gated boolean,
    move_to_board_key text,
    revision integer NOT NULL,
    created_by text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_intake_routes_project_position
    ON factory_intake_routes (org_id, factory_project_id, "position");
CREATE INDEX IF NOT EXISTS factory_intake_routes_project
    ON factory_intake_routes (org_id, factory_project_id);
CREATE TABLE IF NOT EXISTS factory_intake_route_locks (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    locked_at timestamp with time zone NOT NULL,
    seeded_defaults jsonb,
    intake_order jsonb,
    intake_order_origin text,
    intake_evaluator text
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_intake_route_locks_project
    ON factory_intake_route_locks (org_id, factory_project_id);
CREATE TABLE IF NOT EXISTS factory_intake_decisions (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    idempotency_key text NOT NULL,
    outcome text NOT NULL,
    evaluator text NOT NULL,
    board_key text,
    route_id text,
    reason text,
    source_key text,
    title text NOT NULL,
    url text,
    arrival jsonb,
    decided_at timestamp with time zone NOT NULL,
    resolved_at timestamp with time zone,
    resolved_by text
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_intake_decisions_key
    ON factory_intake_decisions (org_id, factory_project_id, idempotency_key);
CREATE INDEX IF NOT EXISTS factory_intake_decisions_project
    ON factory_intake_decisions (org_id, factory_project_id, outcome, decided_at);
CREATE INDEX IF NOT EXISTS factory_intake_decisions_source
    ON factory_intake_decisions (org_id, factory_project_id, source_key);
CREATE TABLE IF NOT EXISTS public.attention_receipts (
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
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_attention_receipts_pkey'
    ) THEN
        ALTER TABLE ONLY public.attention_receipts ADD CONSTRAINT factory_attention_receipts_pkey PRIMARY KEY (id);
    END IF;
END $$;
CREATE INDEX IF NOT EXISTS factory_attention_receipts_source_idx
    ON public.attention_receipts USING btree (org_id, factory_project_id, kind, source_id, occurrence);
CREATE UNIQUE INDEX IF NOT EXISTS factory_attention_receipts_user_source_unique
    ON public.attention_receipts USING btree (org_id, factory_project_id, user_id, kind, source_id, occurrence);
CREATE INDEX IF NOT EXISTS factory_attention_receipts_user_state_idx
    ON public.attention_receipts USING btree (org_id, factory_project_id, user_id, state);
CREATE TABLE IF NOT EXISTS public.factory_deferred_decisions (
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
    claim_generation bigint NOT NULL DEFAULT 0,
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
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_deferred_decisions_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_deferred_decisions ADD CONSTRAINT factory_deferred_decisions_pkey PRIMARY KEY (id);
    END IF;
END $$;
CREATE INDEX IF NOT EXISTS factory_deferred_decisions_claim_idx
    ON public.factory_deferred_decisions USING btree (status, created_at);
CREATE INDEX IF NOT EXISTS factory_deferred_decisions_tenant_evaluation_idx
    ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, evaluation_id);
CREATE UNIQUE INDEX IF NOT EXISTS factory_deferred_decisions_tenant_key_unique
    ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, idempotency_key);
CREATE INDEX IF NOT EXISTS factory_deferred_decisions_tenant_status_created_idx
    ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, status, created_at, id);
CREATE INDEX IF NOT EXISTS factory_deferred_decisions_tenant_status_failed_idx
    ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, status, updated_at, id);
CREATE INDEX IF NOT EXISTS factory_deferred_decisions_tenant_work_item_idx
    ON public.factory_deferred_decisions USING btree (org_id, factory_project_id, work_item_id, created_at);
CREATE TABLE IF NOT EXISTS public.factory_rule_evaluations (
    id uuid NOT NULL,
    ingress_id text NOT NULL,
    created_at timestamp with time zone NOT NULL
);
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_rule_evaluations_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_rule_evaluations ADD CONSTRAINT factory_rule_evaluations_pkey PRIMARY KEY (id);
    END IF;
END $$;
CREATE INDEX IF NOT EXISTS factory_rule_evaluations_ingress_idx
    ON public.factory_rule_evaluations USING btree (ingress_id);
CREATE TABLE IF NOT EXISTS public.factory_rule_ingress (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    identity text NOT NULL,
    result jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL
);
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'factory_rule_ingress_pkey'
    ) THEN
        ALTER TABLE ONLY public.factory_rule_ingress ADD CONSTRAINT factory_rule_ingress_pkey PRIMARY KEY (id);
    END IF;
END $$;
CREATE UNIQUE INDEX IF NOT EXISTS factory_rule_ingress_tenant_identity_unique
    ON public.factory_rule_ingress USING btree (org_id, factory_project_id, identity);
CREATE TABLE IF NOT EXISTS public.agent_api_channel_config (
    platform text NOT NULL,
    data jsonb NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT agent_api_channel_config_pkey PRIMARY KEY (platform)
);
CREATE TABLE IF NOT EXISTS public.agent_api_channel_installations (
    id text NOT NULL,
    platform text NOT NULL,
    "agentId" text NOT NULL,
    status text NOT NULL,
    "webhookId" text,
    data jsonb NOT NULL,
    "configHash" text,
    error text,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT agent_api_channel_installations_pkey PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS idx_channel_installations_platform_agent
    ON public.agent_api_channel_installations USING btree (platform, "agentId");
CREATE UNIQUE INDEX IF NOT EXISTS idx_channel_installations_webhook
    ON public.agent_api_channel_installations USING btree ("webhookId");
CREATE TABLE IF NOT EXISTS public.agent_api_notifications (
    id text NOT NULL,
    "threadId" text NOT NULL,
    source text NOT NULL,
    kind text NOT NULL,
    priority text NOT NULL,
    status text NOT NULL,
    summary text NOT NULL,
    payload jsonb,
    "resourceId" text,
    "agentId" text,
    "sourceId" text,
    "dedupeKey" text,
    "coalesceKey" text,
    "coalescedCount" integer NOT NULL,
    attributes jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "deliveredAt" timestamp without time zone,
    "seenAt" timestamp without time zone,
    "dismissedAt" timestamp without time zone,
    "archivedAt" timestamp without time zone,
    "discardedAt" timestamp without time zone,
    "deliverAt" timestamp without time zone,
    "summaryAt" timestamp without time zone,
    "deliveryReason" text,
    "deliveryAttempts" integer NOT NULL,
    "lastDeliveryAttemptAt" timestamp without time zone,
    "lastDeliveryError" text,
    "deliveredSignalId" text,
    "summarySignalId" text,
    metadata jsonb,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    "deliveredAtZ" timestamp with time zone DEFAULT now(),
    "seenAtZ" timestamp with time zone DEFAULT now(),
    "dismissedAtZ" timestamp with time zone DEFAULT now(),
    "archivedAtZ" timestamp with time zone DEFAULT now(),
    "discardedAtZ" timestamp with time zone DEFAULT now(),
    "deliverAtZ" timestamp with time zone DEFAULT now(),
    "summaryAtZ" timestamp with time zone DEFAULT now(),
    "lastDeliveryAttemptAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT agent_api_notifications_pkey PRIMARY KEY ("threadId", id)
);
CREATE INDEX IF NOT EXISTS idx_notifications_coalescing
    ON public.agent_api_notifications USING btree
       ("threadId", source, kind, status, "agentId", "resourceId", "dedupeKey", "coalesceKey");
CREATE INDEX IF NOT EXISTS idx_notifications_due
    ON public.agent_api_notifications USING btree (status, "deliverAt", "summaryAt");
CREATE INDEX IF NOT EXISTS idx_notifications_thread_status_updated
    ON public.agent_api_notifications USING btree ("threadId", status, "updatedAt");
CREATE TABLE IF NOT EXISTS "agent_api_workspaces" (
    "id" TEXT PRIMARY KEY,
    "status" TEXT NOT NULL,
    "activeVersionId" TEXT,
    "authorId" TEXT,
    "metadata" JSONB,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "updatedAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "createdAtZ" TIMESTAMPTZ DEFAULT now(),
    "updatedAtZ" TIMESTAMPTZ DEFAULT now()
);
CREATE TABLE IF NOT EXISTS "agent_api_workspace_versions" (
    "id" TEXT PRIMARY KEY,
    "workspaceId" TEXT NOT NULL,
    "versionNumber" INTEGER NOT NULL,
    "name" TEXT NOT NULL,
    "description" TEXT,
    "filesystem" JSONB,
    "sandbox" JSONB,
    "mounts" JSONB,
    "search" JSONB,
    "skills" JSONB,
    "tools" JSONB,
    "autoSync" BOOLEAN,
    "operationTimeout" INTEGER,
    "changedFields" JSONB,
    "changeMessage" TEXT,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "createdAtZ" TIMESTAMPTZ DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS "idx_workspace_versions_workspace_version"
    ON "agent_api_workspace_versions" ("workspaceId", "versionNumber");
CREATE TABLE IF NOT EXISTS "agent_api_favorites" (
    "userId" TEXT NOT NULL,
    "entityType" TEXT NOT NULL,
    "entityId" TEXT NOT NULL,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "createdAtZ" TIMESTAMPTZ DEFAULT now(),
    PRIMARY KEY ("userId", "entityType", "entityId")
);
CREATE INDEX IF NOT EXISTS "idx_favorites_entity"
    ON "agent_api_favorites" ("entityType", "entityId");
CREATE TABLE IF NOT EXISTS public.agent_api_agent_versions (
    id text NOT NULL,
    "agentId" text NOT NULL,
    "versionNumber" integer NOT NULL,
    name text NOT NULL,
    description text,
    instructions text NOT NULL,
    model jsonb NOT NULL,
    "modelList" jsonb,
    tools jsonb,
    "defaultOptions" jsonb,
    workflows jsonb,
    agents jsonb,
    "integrationTools" jsonb,
    "toolProviders" jsonb,
    "inputProcessors" jsonb,
    "outputProcessors" jsonb,
    memory jsonb,
    scorers jsonb,
    "mcpClients" jsonb,
    "requestContextSchema" jsonb,
    workspace jsonb,
    skills jsonb,
    "skillsFormat" text,
    durable jsonb,
    browser jsonb,
    "changedFields" jsonb,
    "changeMessage" text,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT agent_api_agent_versions_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS public.agent_api_agents (
    id text NOT NULL,
    status text NOT NULL,
    "activeVersionId" text,
    "authorId" text,
    visibility text,
    metadata jsonb,
    "favoriteCount" integer,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT agent_api_agents_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS public.agent_api_workflow_definitions (
    id text NOT NULL,
    description text,
    metadata jsonb,
    "inputSchema" jsonb NOT NULL,
    "outputSchema" jsonb NOT NULL,
    "stateSchema" jsonb,
    "requestContextSchema" jsonb,
    graph jsonb NOT NULL,
    schedule jsonb,
    status text NOT NULL,
    source text NOT NULL,
    "authorId" text,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT agent_api_workflow_definitions_pkey PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS idx_workflow_definitions_status
    ON public.agent_api_workflow_definitions USING btree (status);
CREATE TABLE IF NOT EXISTS factory_run_bindings (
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
    stop_requested_at timestamp with time zone,
    PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS factory_run_bindings_session_idx
    ON factory_run_bindings (factory_project_id, thread_id, resource_id, session_id);
CREATE INDEX IF NOT EXISTS factory_run_bindings_org_thread_idx
    ON factory_run_bindings (org_id, thread_id, resource_id, session_id);
CREATE INDEX IF NOT EXISTS factory_run_bindings_org_session_idx
    ON factory_run_bindings (org_id, session_id);
CREATE INDEX IF NOT EXISTS factory_run_bindings_status_idx
    ON factory_run_bindings (status);
CREATE TABLE IF NOT EXISTS factory_tool_result_cursors (
    binding_id text NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    last_message_created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    PRIMARY KEY (binding_id)
);
CREATE TABLE IF NOT EXISTS factory_pending_starts (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    binding_id text NOT NULL,
    kickoff_key text NOT NULL,
    message text,
    status text NOT NULL,
    attempts integer NOT NULL,
    claim_generation bigint NOT NULL DEFAULT 0,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS factory_pending_starts_claim_idx
    ON factory_pending_starts (status, created_at);
CREATE UNIQUE INDEX IF NOT EXISTS factory_pending_starts_tenant_kickoff_unique
    ON factory_pending_starts (org_id, factory_project_id, kickoff_key);
CREATE TABLE IF NOT EXISTS public.agent_api_prompt_blocks (
    id text PRIMARY KEY NOT NULL,
    status text NOT NULL,
    "activeVersionId" text,
    "authorId" text,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW(),
    "updatedAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE TABLE IF NOT EXISTS public.agent_api_prompt_block_versions (
    id text PRIMARY KEY NOT NULL,
    "blockId" text NOT NULL,
    "versionNumber" integer NOT NULL,
    name text NOT NULL,
    description text,
    content text NOT NULL,
    rules jsonb,
    "requestContextSchema" jsonb,
    "changedFields" jsonb,
    "changeMessage" text,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE UNIQUE INDEX IF NOT EXISTS "idx_prompt_block_versions_block_version"
    ON public.agent_api_prompt_block_versions ("blockId", "versionNumber");
CREATE TABLE IF NOT EXISTS public.agent_api_skills (
    id text PRIMARY KEY NOT NULL,
    status text NOT NULL,
    "activeVersionId" text,
    "authorId" text,
    visibility text,
    "favoriteCount" integer,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW(),
    "updatedAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE TABLE IF NOT EXISTS public.agent_api_skill_versions (
    id text PRIMARY KEY NOT NULL,
    "skillId" text NOT NULL,
    "versionNumber" integer NOT NULL,
    name text NOT NULL,
    description text NOT NULL,
    instructions text NOT NULL,
    license text,
    compatibility jsonb,
    source jsonb,
    "references" jsonb,
    scripts jsonb,
    assets jsonb,
    files jsonb,
    metadata jsonb,
    tree jsonb,
    "changedFields" jsonb,
    "changeMessage" text,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE UNIQUE INDEX IF NOT EXISTS "idx_skill_versions_skill_version"
    ON public.agent_api_skill_versions ("skillId", "versionNumber");
CREATE TABLE IF NOT EXISTS public.agent_api_skill_blobs (
    hash text PRIMARY KEY NOT NULL,
    content text NOT NULL,
    size integer NOT NULL,
    "mimeType" text,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE TABLE IF NOT EXISTS "agent_api_datasets" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "name" TEXT NOT NULL,
    "description" TEXT,
    "metadata" JSONB,
    "inputSchema" JSONB,
    "groundTruthSchema" JSONB,
    "requestContextSchema" JSONB,
    "tags" JSONB,
    "targetType" TEXT,
    "targetIds" JSONB,
    "scorerIds" JSONB,
    "organizationId" TEXT,
    "projectId" TEXT,
    "candidateKey" TEXT,
    "candidateId" TEXT,
    "version" INTEGER NOT NULL,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "updatedAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "createdAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now(),
    "updatedAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now()
);
CREATE TABLE IF NOT EXISTS "agent_api_dataset_items" (
    "id" TEXT NOT NULL,
    "datasetId" TEXT NOT NULL,
    "datasetVersion" INTEGER NOT NULL,
    "externalId" TEXT,
    "organizationId" TEXT,
    "projectId" TEXT,
    "validTo" INTEGER,
    "isDeleted" BOOLEAN NOT NULL,
    "input" JSONB NOT NULL,
    "groundTruth" JSONB,
    "requestContext" JSONB,
    "metadata" JSONB,
    "source" JSONB,
    "expectedTrajectory" JSONB,
    "toolMocks" JSONB,
    "unmockedToolPolicy" TEXT,
    "scorerIds" JSONB,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "updatedAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "createdAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now(),
    "updatedAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now(),
    PRIMARY KEY ("id", "datasetVersion")
);
CREATE TABLE IF NOT EXISTS "agent_api_dataset_versions" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "datasetId" TEXT NOT NULL,
    "version" INTEGER NOT NULL,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "createdAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now()
);
CREATE TABLE IF NOT EXISTS "agent_api_experiments" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "name" TEXT,
    "description" TEXT,
    "metadata" JSONB,
    "provenance" JSONB,
    "runnerAttestation" JSONB,
    "experimentSetId" TEXT,
    "comparisonId" TEXT,
    "variantId" TEXT,
    "trialIndex" INTEGER,
    "datasetId" TEXT,
    "datasetVersion" INTEGER,
    "targetType" TEXT,
    "targetId" TEXT,
    "scorerIds" JSONB,
    "scorerVersions" JSONB,
    "status" TEXT NOT NULL,
    "totalItems" INTEGER NOT NULL,
    "succeededCount" INTEGER NOT NULL,
    "failedCount" INTEGER NOT NULL,
    "skippedCount" INTEGER NOT NULL,
    "startedAt" TIMESTAMP WITHOUT TIME ZONE,
    "completedAt" TIMESTAMP WITHOUT TIME ZONE,
    "agentVersion" TEXT,
    "organizationId" TEXT,
    "projectId" TEXT,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "updatedAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "startedAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now(),
    "completedAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now(),
    "createdAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now(),
    "updatedAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now()
);
CREATE TABLE IF NOT EXISTS "agent_api_experiment_results" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "experimentId" TEXT NOT NULL,
    "itemId" TEXT NOT NULL,
    "itemDatasetVersion" INTEGER,
    "input" JSONB NOT NULL,
    "output" JSONB,
    "groundTruth" JSONB,
    "metadata" JSONB,
    "error" JSONB,
    "startedAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "completedAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "retryCount" INTEGER NOT NULL,
    "attempt" INTEGER,
    "traceId" TEXT,
    "status" TEXT,
    "tags" JSONB,
    "comment" TEXT,
    "toolMockReport" JSONB,
    "organizationId" TEXT,
    "projectId" TEXT,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "startedAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now(),
    "completedAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now(),
    "createdAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now()
);
CREATE INDEX IF NOT EXISTS "idx_dataset_items_dataset_validto" ON "agent_api_dataset_items" ("datasetId", "validTo");
CREATE INDEX IF NOT EXISTS "idx_dataset_items_dataset_version" ON "agent_api_dataset_items" ("datasetId", "datasetVersion");
CREATE INDEX IF NOT EXISTS "idx_dataset_items_external_id_history" ON "agent_api_dataset_items" ("datasetId", "externalId", "datasetVersion");
CREATE INDEX IF NOT EXISTS "idx_dataset_items_dataset_validto_deleted" ON "agent_api_dataset_items" ("datasetId", "validTo", "isDeleted");
CREATE INDEX IF NOT EXISTS "idx_dataset_versions_dataset_version" ON "agent_api_dataset_versions" ("datasetId", "version");
CREATE UNIQUE INDEX IF NOT EXISTS "idx_dataset_versions_dataset_version_unique" ON "agent_api_dataset_versions" ("datasetId", "version");
CREATE INDEX IF NOT EXISTS "idx_datasets_org_project" ON "agent_api_datasets" ("organizationId", "projectId");
CREATE INDEX IF NOT EXISTS "idx_datasets_candidate" ON "agent_api_datasets" ("candidateKey", "candidateId");
CREATE INDEX IF NOT EXISTS "idx_dataset_items_org_project" ON "agent_api_dataset_items" ("organizationId", "projectId");
CREATE INDEX IF NOT EXISTS "idx_experiments_datasetid" ON "agent_api_experiments" ("datasetId");
CREATE INDEX IF NOT EXISTS "idx_experiments_grouping" ON "agent_api_experiments" ("experimentSetId", "comparisonId", "variantId", "trialIndex");
CREATE INDEX IF NOT EXISTS "idx_experiment_results_experimentid" ON "agent_api_experiment_results" ("experimentId");
CREATE UNIQUE INDEX IF NOT EXISTS "idx_experiment_results_exp_item_attempt" ON "agent_api_experiment_results" ("experimentId", "itemId", "attempt");
CREATE INDEX IF NOT EXISTS "idx_experiments_org_project" ON "agent_api_experiments" ("organizationId", "projectId");
CREATE INDEX IF NOT EXISTS "idx_experiment_results_org_project" ON "agent_api_experiment_results" ("organizationId", "projectId");
CREATE INDEX IF NOT EXISTS "idx_experiment_results_tags_gin" ON "agent_api_experiment_results" USING gin ("tags");
CREATE TABLE IF NOT EXISTS public.agent_api_threads (
    id text PRIMARY KEY NOT NULL,
    "resourceId" text NOT NULL,
    title text NOT NULL,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
CREATE TABLE IF NOT EXISTS public.agent_api_messages (
    id text PRIMARY KEY NOT NULL,
    thread_id text NOT NULL,
    content text NOT NULL,
    role text NOT NULL,
    type text NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "resourceId" text,
    "createdAtZ" timestamp with time zone DEFAULT now()
);
CREATE TABLE IF NOT EXISTS public.agent_api_resources (
    id text PRIMARY KEY NOT NULL,
    "workingMemory" text,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
CREATE TABLE IF NOT EXISTS public.agent_api_observational_memory (
    id text PRIMARY KEY NOT NULL,
    "lookupKey" text NOT NULL,
    scope text NOT NULL,
    "resourceId" text,
    "threadId" text,
    "activeObservations" text NOT NULL,
    "activeObservationsPendingUpdate" text,
    "originType" text NOT NULL,
    config text NOT NULL,
    "generationCount" integer NOT NULL,
    "supersededBy" text,
    "lastObservedAt" timestamp without time zone,
    "lastReflectionAt" timestamp without time zone,
    "pendingMessageTokens" integer NOT NULL,
    "totalTokensObserved" integer NOT NULL,
    "observationTokenCount" integer NOT NULL,
    "isObserving" boolean NOT NULL,
    "isReflecting" boolean NOT NULL,
    "observedMessageIds" jsonb,
    "observedTimezone" text,
    "bufferedObservations" text,
    "bufferedObservationTokens" integer,
    "bufferedMessageIds" jsonb,
    "bufferedReflection" text,
    "bufferedReflectionTokens" integer,
    "bufferedReflectionInputTokens" integer,
    "reflectedObservationLineCount" integer,
    "bufferedObservationChunks" jsonb,
    "isBufferingObservation" boolean NOT NULL,
    "isBufferingReflection" boolean NOT NULL,
    "lastBufferedAtTokens" integer NOT NULL,
    "lastBufferedAtTime" timestamp without time zone,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "lastObservedAtZ" timestamp with time zone DEFAULT now(),
    "lastReflectionAtZ" timestamp with time zone DEFAULT now(),
    "lastBufferedAtTimeZ" timestamp with time zone DEFAULT now(),
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
CREATE TABLE IF NOT EXISTS public.agent_api_memory_run_fences (
    "runId" text PRIMARY KEY NOT NULL,
    generation bigint NOT NULL,
    "ownerId" text NOT NULL,
    "retiredAt" bigint
);
CREATE INDEX IF NOT EXISTS agent_api_threads_resourceid_createdat_idx
    ON public.agent_api_threads ("resourceId", "createdAt" DESC);
CREATE INDEX IF NOT EXISTS agent_api_threads_metadata_gin_idx
    ON public.agent_api_threads USING gin (metadata jsonb_path_ops);
CREATE INDEX IF NOT EXISTS agent_api_messages_thread_id_createdat_idx
    ON public.agent_api_messages (thread_id, "createdAt" DESC);
CREATE INDEX IF NOT EXISTS idx_om_lookup_key
    ON public.agent_api_observational_memory ("lookupKey");
CREATE TABLE IF NOT EXISTS "public"."agent_api_background_tasks" (
    id text NOT NULL PRIMARY KEY,
    tool_call_id text NOT NULL,
    tool_name text NOT NULL,
    agent_id text NOT NULL,
    run_id text NOT NULL,
    thread_id text,
    resource_id text,
    status text NOT NULL,
    args jsonb NOT NULL,
    result jsonb,
    error jsonb,
    suspend_payload jsonb,
    retry_count integer NOT NULL,
    max_retries integer NOT NULL,
    timeout_ms integer NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "startedAt" timestamp without time zone,
    "suspendedAt" timestamp without time zone,
    "completedAt" timestamp without time zone,
    "ownerId" text,
    "leaseExpiresAt" timestamp without time zone,
    "expiresAt" timestamp without time zone,
    metadata jsonb,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "startedAtZ" timestamp with time zone DEFAULT now(),
    "suspendedAtZ" timestamp with time zone DEFAULT now(),
    "completedAtZ" timestamp with time zone DEFAULT now(),
    "leaseExpiresAtZ" timestamp with time zone DEFAULT now(),
    "expiresAtZ" timestamp with time zone DEFAULT now()
);
CREATE INDEX IF NOT EXISTS "agent_api_bg_tasks_status_created_at_idx"
    ON public.agent_api_background_tasks (status, "createdAt");
CREATE INDEX IF NOT EXISTS "agent_api_bg_tasks_agent_status_idx"
    ON public.agent_api_background_tasks (agent_id, status);
CREATE INDEX IF NOT EXISTS "agent_api_bg_tasks_thread_idx"
    ON public.agent_api_background_tasks (thread_id, "createdAt");
CREATE INDEX IF NOT EXISTS "agent_api_bg_tasks_tool_call_idx"
    ON public.agent_api_background_tasks (tool_call_id);
CREATE TABLE IF NOT EXISTS "public"."agent_api_schedules" (
    id text NOT NULL PRIMARY KEY,
    target jsonb NOT NULL,
    cron text NOT NULL,
    timezone text,
    status text NOT NULL,
    next_fire_at bigint NOT NULL,
    last_fire_at bigint,
    last_run_id text,
    created_at bigint NOT NULL,
    updated_at bigint NOT NULL,
    metadata jsonb,
    owner_type text,
    owner_id text,
    run_at bigint,
    end_at bigint
);
CREATE INDEX IF NOT EXISTS "idx_agent_api_schedules_status_next_fire"
    ON public.agent_api_schedules (status, next_fire_at);
CREATE TABLE IF NOT EXISTS "public"."agent_api_schedule_triggers" (
    id text NOT NULL PRIMARY KEY,
    schedule_id text NOT NULL,
    run_id text,
    scheduled_fire_at bigint NOT NULL,
    actual_fire_at bigint NOT NULL,
    outcome text NOT NULL,
    error text,
    trigger_kind text NOT NULL,
    parent_trigger_id text,
    metadata jsonb
);
CREATE INDEX IF NOT EXISTS "idx_agent_api_schedule_triggers_schedule_fire"
    ON public.agent_api_schedule_triggers (schedule_id, actual_fire_at DESC);
CREATE TABLE IF NOT EXISTS public.agent_api_scorer_definition_versions (
    id text NOT NULL,
    "scorerDefinitionId" text NOT NULL,
    "versionNumber" integer NOT NULL,
    name text NOT NULL,
    description text,
    type text NOT NULL,
    model jsonb,
    instructions text,
    "scoreRange" jsonb,
    "presetConfig" jsonb,
    "defaultSampling" jsonb,
    "changedFields" jsonb,
    "changeMessage" text,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT agent_api_scorer_definition_versions_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS public.agent_api_scorer_definitions (
    id text NOT NULL,
    status text NOT NULL,
    "activeVersionId" text,
    "authorId" text,
    "organizationId" text,
    "projectId" text,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT agent_api_scorer_definitions_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS public.agent_api_scorers (
    id text NOT NULL,
    "scorerId" text NOT NULL,
    "traceId" text,
    "spanId" text,
    "runId" text NOT NULL,
    scorer jsonb NOT NULL,
    "preprocessStepResult" jsonb,
    "extractStepResult" jsonb,
    "analyzeStepResult" jsonb,
    score double precision NOT NULL,
    reason text,
    metadata jsonb,
    "preprocessPrompt" text,
    "extractPrompt" text,
    "generateScorePrompt" text,
    "generateReasonPrompt" text,
    "analyzePrompt" text,
    "reasonPrompt" text,
    input jsonb NOT NULL,
    output jsonb NOT NULL,
    "additionalContext" jsonb,
    "requestContext" jsonb,
    "entityType" text,
    entity jsonb,
    "entityId" text,
    source text NOT NULL,
    "resourceId" text,
    "threadId" text,
    "organizationId" text,
    "userId" text,
    "projectId" text,
    "batchId" text,
    "datasetId" text,
    "datasetItemId" text,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT agent_api_scorers_pkey PRIMARY KEY (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_scorer_definition_versions_def_version
    ON public.agent_api_scorer_definition_versions USING btree ("scorerDefinitionId", "versionNumber");
CREATE INDEX IF NOT EXISTS agent_api_scores_trace_id_span_id_created_at_idx
    ON public.agent_api_scorers USING btree ("traceId", "spanId", "createdAt" DESC);
CREATE TABLE IF NOT EXISTS public.agent_api_thread_state (
    "threadId" text NOT NULL,
    type text NOT NULL,
    value jsonb NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    PRIMARY KEY ("threadId", type)
);
CREATE TABLE IF NOT EXISTS public.agent_api_tool_provider_connections (
    "authorId" text NOT NULL,
    "providerId" text NOT NULL,
    "connectionId" text NOT NULL,
    toolkit text NOT NULL,
    label text,
    scope text NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    PRIMARY KEY ("authorId", "providerId", "connectionId")
);
CREATE INDEX IF NOT EXISTS idx_tool_provider_connections_author
    ON public.agent_api_tool_provider_connections USING btree ("authorId", "providerId", toolkit);
CREATE TABLE IF NOT EXISTS public.agent_api_workflow_run_entries (
    workflow_name text NOT NULL,
    run_id text NOT NULL,
    seq integer NOT NULL,
    kind text NOT NULL,
    step_id text,
    payload jsonb,
    first_seq integer
);
CREATE TABLE IF NOT EXISTS public.agent_api_workflow_run_owners (
    "runId" text NOT NULL,
    generation bigint NOT NULL,
    "ownerId" text NOT NULL,
    "leaseExpiresAt" bigint,
    "updatedAt" bigint NOT NULL
);
CREATE TABLE IF NOT EXISTS public.agent_api_workflow_runs (
    workflow_name text NOT NULL,
    run_id text NOT NULL,
    "resourceId" text,
    "threadId" text,
    status text NOT NULL,
    header jsonb NOT NULL,
    "lastSeq" integer NOT NULL,
    "startStateSeq" integer NOT NULL,
    "stateShared" boolean NOT NULL,
    "stateSeq" integer NOT NULL,
    "statePatchCount" integer NOT NULL,
    "statePatchBytes" integer NOT NULL,
    "stateBytes" integer,
    "runToken" text NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
CREATE TABLE IF NOT EXISTS public.agent_api_workflow_snapshot (
    workflow_name text NOT NULL,
    run_id text NOT NULL,
    "resourceId" text,
    snapshot jsonb NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'agent_api_workflow_run_entries_pkey'
    ) THEN
        ALTER TABLE ONLY public.agent_api_workflow_run_entries ADD CONSTRAINT agent_api_workflow_run_entries_pkey PRIMARY KEY (workflow_name, run_id, seq);
    END IF;
END $$;
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'agent_api_workflow_run_owners_pkey'
    ) THEN
        ALTER TABLE ONLY public.agent_api_workflow_run_owners ADD CONSTRAINT agent_api_workflow_run_owners_pkey PRIMARY KEY ("runId");
    END IF;
END $$;
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'agent_api_workflow_runs_pkey'
    ) THEN
        ALTER TABLE ONLY public.agent_api_workflow_runs ADD CONSTRAINT agent_api_workflow_runs_pkey PRIMARY KEY (workflow_name, run_id);
    END IF;
END $$;
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'public_agent_api_workflow_snapshot_workflow_name_run_id_key'
    ) THEN
        ALTER TABLE ONLY public.agent_api_workflow_snapshot ADD CONSTRAINT public_agent_api_workflow_snapshot_workflow_name_run_id_key UNIQUE (workflow_name, run_id);
    END IF;
END $$;
ALTER TABLE ONLY public.agent_api_workflow_snapshot REPLICA IDENTITY USING INDEX public_agent_api_workflow_snapshot_workflow_name_run_id_key;
CREATE INDEX IF NOT EXISTS agent_api_workflow_run_entries_state_base_idx ON public.agent_api_workflow_run_entries USING btree (((payload ->> 'workflowName'::text)), ((payload ->> 'runId'::text))) WHERE (kind = 'state-base'::text);
CREATE INDEX IF NOT EXISTS agent_api_workflow_run_entries_step_idx ON public.agent_api_workflow_run_entries USING btree (workflow_name, run_id, kind, step_id, seq);
CREATE INDEX IF NOT EXISTS agent_api_workflow_runs_name_createdat_idx ON public.agent_api_workflow_runs USING btree (workflow_name, "createdAt" DESC);
CREATE INDEX IF NOT EXISTS agent_api_workflow_runs_name_status_createdat_idx ON public.agent_api_workflow_runs USING btree (workflow_name, status, "createdAt" DESC);
CREATE INDEX IF NOT EXISTS agent_api_workflow_runs_threadid_idx ON public.agent_api_workflow_runs USING btree ("threadId");
CREATE INDEX IF NOT EXISTS agent_api_workflow_snapshot_name_createdat_idx ON public.agent_api_workflow_snapshot USING btree (workflow_name, "createdAt" DESC);
CREATE INDEX IF NOT EXISTS agent_api_workflow_snapshot_name_status_createdat_idx ON public.agent_api_workflow_snapshot USING btree (workflow_name, ((snapshot ->> 'status'::text)), "createdAt" DESC);
CREATE INDEX IF NOT EXISTS agent_api_workflow_snapshot_threadid_idx ON public.agent_api_workflow_snapshot USING btree (COALESCE((jsonb_path_query_first(snapshot, '$."context".*?(@."status" == "suspended")."suspendPayload"."__streamState"."messageList"."memoryInfo"."threadId"'::jsonpath) #>> '{}'::text[]), (snapshot #>> '{context,input,messageListState,memoryInfo,threadId}'::text[])));

-- migrations/whole-schema-boards.sql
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


CREATE TABLE IF NOT EXISTS public.board_phases (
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
        ALTER TABLE ONLY public.board_phases ADD CONSTRAINT factory_board_phases_pkey PRIMARY KEY (id);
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


CREATE INDEX IF NOT EXISTS factory_board_phases_project ON public.board_phases USING btree (org_id, factory_project_id);


CREATE UNIQUE INDEX IF NOT EXISTS factory_board_phases_project_board_phase ON public.board_phases USING btree (org_id, factory_project_id, board_key, phase_key);


CREATE UNIQUE INDEX IF NOT EXISTS factory_board_versions_scope_unique ON public.factory_board_versions USING btree (org_id, factory_project_id);


CREATE INDEX IF NOT EXISTS factory_boards_project ON public.factory_boards USING btree (org_id, factory_project_id);


CREATE UNIQUE INDEX IF NOT EXISTS factory_boards_project_key ON public.factory_boards USING btree (org_id, factory_project_id, board_key);

-- migrations/whole-schema-projects-runs.sql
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

CREATE TABLE IF NOT EXISTS projects (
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
        ALTER TABLE ONLY projects ADD CONSTRAINT factory_projects_pkey PRIMARY KEY (id);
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

CREATE INDEX IF NOT EXISTS factory_projects_org_updated_at_idx ON projects USING btree (org_id, updated_at);

CREATE UNIQUE INDEX IF NOT EXISTS factory_sandbox_env_revisions_org_project_key ON factory_sandbox_env_revisions USING btree (org_id, project_id);

CREATE UNIQUE INDEX IF NOT EXISTS factory_sandbox_envs_org_project_name_key ON factory_sandbox_envs USING btree (org_id, project_id, name);

CREATE UNIQUE INDEX IF NOT EXISTS factory_skill_override_revisions_scope_key ON factory_skill_override_revisions USING btree (org_id, factory_project_id);

CREATE UNIQUE INDEX IF NOT EXISTS factory_skill_overrides_scope_key ON factory_skill_overrides USING btree (org_id, factory_project_id, skill_name);

-- migrations/whole-schema-work-items.sql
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

-- migrations/whole-schema-intake-integrations.sql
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

-- migrations/factory-provider-fresh-schema.sql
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

-- migrations/whole-schema-spans.sql
CREATE OR REPLACE FUNCTION public.trigger_set_timestamps() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        NEW."createdAt" = NOW();
        NEW."updatedAt" = NOW();
        NEW."createdAtZ" = NOW();
        NEW."updatedAtZ" = NOW();
    ELSIF TG_OP = 'UPDATE' THEN
        NEW."updatedAt" = NOW();
        NEW."updatedAtZ" = NOW();
        NEW."createdAt" = OLD."createdAt";
        NEW."createdAtZ" = OLD."createdAtZ";
    END IF;
    RETURN NEW;
END;
$$;




CREATE TABLE IF NOT EXISTS public.agent_api_ai_spans (
    "traceId" text NOT NULL,
    "spanId" text NOT NULL,
    name text NOT NULL,
    "spanType" text NOT NULL,
    "isEvent" boolean NOT NULL,
    "startedAt" timestamp without time zone NOT NULL,
    "parentSpanId" text,
    "entityType" text,
    "entityId" text,
    "entityName" text,
    "parentEntityType" text,
    "parentEntityId" text,
    "parentEntityName" text,
    "rootEntityType" text,
    "rootEntityId" text,
    "rootEntityName" text,
    "userId" text,
    "organizationId" text,
    "resourceId" text,
    "runId" text,
    "sessionId" text,
    "threadId" text,
    "requestId" text,
    environment text,
    "serviceName" text,
    scope jsonb,
    "entityVersionId" text,
    "parentEntityVersionId" text,
    "rootEntityVersionId" text,
    "experimentId" text,
    source text,
    metadata jsonb,
    tags jsonb,
    attributes jsonb,
    links jsonb,
    input jsonb,
    output jsonb,
    error jsonb,
    "endedAt" timestamp without time zone,
    "requestContext" jsonb,
    "inputPreview" text,
    "outputPreview" text,
    "errorPreview" text,
    "timeToFirstChunkMs" double precision,
    "externalParentSpanId" text,
    "resumedFromSpanId" text,
    model text,
    provider text,
    outcome text,
    "stopReason" text,
    "stopReasonContext" jsonb,
    "timeToFirstTokenMs" double precision,
    "errorCount" integer,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone,
    "startedAtZ" timestamp with time zone DEFAULT now(),
    "endedAtZ" timestamp with time zone DEFAULT now(),
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);


DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'public_agent_api_ai_spans_traceid_spanid_pk'
    ) THEN
        ALTER TABLE ONLY public.agent_api_ai_spans ADD CONSTRAINT public_agent_api_ai_spans_traceid_spanid_pk PRIMARY KEY ("traceId", "spanId");
    END IF;
END $$;


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_entitytype_entityid_idx ON public.agent_api_ai_spans USING btree ("entityType", "entityId");


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_entitytype_entityname_idx ON public.agent_api_ai_spans USING btree ("entityType", "entityName");


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_metadata_gin_idx ON public.agent_api_ai_spans USING gin (metadata);


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_name_idx ON public.agent_api_ai_spans USING btree (name);


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_orgid_userid_idx ON public.agent_api_ai_spans USING btree ("organizationId", "userId");


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_parentspanid_startedat_idx ON public.agent_api_ai_spans USING btree ("parentSpanId", "startedAt" DESC);


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_root_spans_idx ON public.agent_api_ai_spans USING btree ("startedAt" DESC) WHERE ("parentSpanId" IS NULL);


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_spantype_startedat_idx ON public.agent_api_ai_spans USING btree ("spanType", "startedAt" DESC);


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_tags_gin_idx ON public.agent_api_ai_spans USING gin (tags);


CREATE INDEX IF NOT EXISTS agent_api_ai_spans_traceid_startedat_idx ON public.agent_api_ai_spans USING btree ("traceId", "startedAt" DESC);


CREATE OR REPLACE TRIGGER agent_api_ai_spans_timestamps BEFORE INSERT OR UPDATE ON public.agent_api_ai_spans FOR EACH ROW EXECUTE FUNCTION public.trigger_set_timestamps();

-- crates/scarlett-server/src/api/schema/fresh-schema.rs
CREATE TABLE IF NOT EXISTS public.scarlett_provider_accounts (
            "authorId" text NOT NULL, "providerId" text NOT NULL, "connectionId" text NOT NULL,
            account_id text NOT NULL,
            PRIMARY KEY ("authorId", "providerId", "connectionId"),
            UNIQUE ("providerId", account_id),
            FOREIGN KEY ("authorId", "providerId", "connectionId")
                REFERENCES public.agent_api_tool_provider_connections ("authorId", "providerId", "connectionId")
                ON DELETE CASCADE
        );

    CREATE INDEX IF NOT EXISTS idx_agent_api_schedule_triggers_native_agent_outstanding
    ON public.agent_api_schedule_triggers (actual_fire_at, id)
    WHERE outcome IN ('native-agent-pending', 'native-agent-running', 'native-agent-detached-running');

    CREATE OR REPLACE FUNCTION public.scarlett_message_metadata(message_content text)
    RETURNS jsonb LANGUAGE plpgsql IMMUTABLE STRICT
    SET search_path = pg_catalog
    AS $fn$
    BEGIN
        RETURN message_content::jsonb -> 'metadata';
    EXCEPTION WHEN data_exception THEN
        RETURN NULL;
    END;
    $fn$;

-- crates/scarlett-runtime/src/pg/responses_lineage.sql
CREATE TABLE public.agent_api_responses (
    response_id text PRIMARY KEY REFERENCES public.agent_api_messages(id) ON DELETE CASCADE,
    conversation_id text NOT NULL REFERENCES public.agent_api_threads(id) ON DELETE CASCADE,
    agent_id text NOT NULL,
    incarnation bigint GENERATED ALWAYS AS IDENTITY,
    previous_response_id text,
    previous_incarnation bigint,
    member_count integer NOT NULL CHECK (member_count > 0),
    CHECK ((previous_response_id IS NULL) = (previous_incarnation IS NULL)),
    CHECK (previous_response_id <> response_id)
);

CREATE INDEX agent_api_responses_conversation_idx ON public.agent_api_responses(conversation_id);

CREATE TABLE public.agent_api_response_members (
    message_id text PRIMARY KEY REFERENCES public.agent_api_messages(id) ON DELETE CASCADE,
    response_id text NOT NULL REFERENCES public.agent_api_responses(response_id) ON DELETE CASCADE,
    ordinal integer NOT NULL CHECK (ordinal > 0),
    role text NOT NULL CHECK (role IN ('assistant', 'user')),
    content text NOT NULL,
    UNIQUE (response_id, ordinal)
);

CREATE FUNCTION public.agent_api_retire_response_membership() RETURNS trigger
LANGUAGE plpgsql SET search_path TO pg_catalog AS $$
BEGIN
    IF NEW.id IS DISTINCT FROM OLD.id
        OR NEW.thread_id IS DISTINCT FROM OLD.thread_id
        OR NEW.role IS DISTINCT FROM OLD.role
        OR (NEW."resourceId" IS DISTINCT FROM OLD."resourceId" AND EXISTS (
            SELECT 1 FROM public.agent_api_response_members m
            JOIN public.agent_api_responses r USING (response_id)
            JOIN public.agent_api_threads t ON t.id = r.conversation_id
            WHERE m.message_id = OLD.id AND t."resourceId" IS DISTINCT FROM NEW."resourceId"
        )) THEN
        DELETE FROM public.agent_api_responses WHERE response_id = OLD.id;
        DELETE FROM public.agent_api_response_members WHERE message_id = OLD.id;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER agent_api_retire_response_membership
    BEFORE UPDATE OF id, thread_id, role, "resourceId" ON public.agent_api_messages
    FOR EACH ROW EXECUTE FUNCTION public.agent_api_retire_response_membership();

-- crates/scarlett-server/src/api/factory-agent-api-api-datasets.rs
CREATE TABLE IF NOT EXISTS agent_api_datasets (id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT, metadata JSONB, "inputSchema" JSONB, "groundTruthSchema" JSONB, "requestContextSchema" JSONB, tags JSONB, "targetType" TEXT, "targetIds" JSONB, "scorerIds" JSONB, "organizationId" TEXT, "projectId" TEXT, "candidateKey" TEXT, "candidateId" TEXT, version INTEGER NOT NULL, "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL);
CREATE TABLE IF NOT EXISTS agent_api_dataset_items (id TEXT NOT NULL, "datasetId" TEXT NOT NULL, "datasetVersion" INTEGER NOT NULL, "externalId" TEXT, "organizationId" TEXT, "projectId" TEXT, "validTo" INTEGER, "isDeleted" BOOLEAN NOT NULL DEFAULT FALSE, input JSONB NOT NULL, "groundTruth" JSONB, "requestContext" JSONB, metadata JSONB, source JSONB, "expectedTrajectory" JSONB, "toolMocks" JSONB, "unmockedToolPolicy" TEXT, "scorerIds" JSONB, "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL, PRIMARY KEY (id, "datasetVersion"));
CREATE INDEX IF NOT EXISTS agent_api_dataset_items_identity_idx ON agent_api_dataset_items("datasetId", "externalId");
CREATE TABLE IF NOT EXISTS agent_api_dataset_versions (id TEXT PRIMARY KEY, "datasetId" TEXT NOT NULL, version INTEGER NOT NULL, "createdAt" TIMESTAMPTZ NOT NULL, "createdAtZ" TIMESTAMP);
CREATE TABLE IF NOT EXISTS agent_api_experiments (id TEXT PRIMARY KEY, name TEXT, description TEXT, metadata JSONB, provenance JSONB, "runnerAttestation" JSONB, "experimentSetId" TEXT, "comparisonId" TEXT, "variantId" TEXT, "trialIndex" INTEGER, "datasetId" TEXT, "datasetVersion" INTEGER, "targetType" TEXT, "targetId" TEXT, "scorerIds" JSONB, "scorerVersions" JSONB, status TEXT NOT NULL, "totalItems" INTEGER NOT NULL, "succeededCount" INTEGER NOT NULL, "failedCount" INTEGER NOT NULL, "skippedCount" INTEGER NOT NULL DEFAULT 0, "startedAt" TIMESTAMP, "completedAt" TIMESTAMP, "startedAtZ" TIMESTAMPTZ, "completedAtZ" TIMESTAMPTZ, "agentVersion" TEXT, "organizationId" TEXT, "projectId" TEXT, "createdAt" TIMESTAMP NOT NULL, "createdAtZ" TIMESTAMP, "updatedAt" TIMESTAMP NOT NULL, "updatedAtZ" TIMESTAMP);
CREATE TABLE IF NOT EXISTS agent_api_experiment_results (id TEXT PRIMARY KEY, "experimentId" TEXT NOT NULL, "itemId" TEXT NOT NULL, "itemDatasetVersion" INTEGER, input JSONB NOT NULL, output JSONB, "groundTruth" JSONB, metadata JSONB, error JSONB, "startedAt" TIMESTAMP NOT NULL, "startedAtZ" TIMESTAMP, "completedAt" TIMESTAMP NOT NULL, "completedAtZ" TIMESTAMP, "retryCount" INTEGER NOT NULL, attempt INTEGER, "traceId" TEXT, status TEXT, tags JSONB, comment TEXT, "toolMockReport" JSONB, "organizationId" TEXT, "projectId" TEXT, "createdAt" TIMESTAMP NOT NULL, "createdAtZ" TIMESTAMP);

-- migrations/factory-experiment-scoring-schema.sql
CREATE UNIQUE INDEX IF NOT EXISTS agent_api_experiment_results_scorer_job_fk_idx
    ON agent_api_experiment_results (id,"experimentId","itemId",attempt);

CREATE TABLE IF NOT EXISTS agent_api_experiment_scorer_jobs (
    id TEXT PRIMARY KEY,
    "experimentId" TEXT NOT NULL,
    "itemId" TEXT NOT NULL,
    attempt INTEGER NOT NULL CHECK (attempt >= 0),
    "resultId" TEXT NOT NULL,
    "datasetId" TEXT NOT NULL,
    "targetId" TEXT NOT NULL,
    "scorerIds" JSONB NOT NULL CHECK (jsonb_typeof("scorerIds") = 'array'),
    "scorerVersions" JSONB,
    "organizationId" TEXT NOT NULL,
    "userId" TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    "claimToken" TEXT,
    "leaseUntil" TIMESTAMPTZ,
    scores JSONB,
    "scoreIds" TEXT[] NOT NULL DEFAULT '{}',
    "createdAt" TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    "updatedAt" TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    UNIQUE ("experimentId","itemId",attempt),
    FOREIGN KEY ("resultId","experimentId","itemId",attempt)
        REFERENCES agent_api_experiment_results (id,"experimentId","itemId",attempt) ON DELETE CASCADE,
    CHECK ((status = 'pending' AND "claimToken" IS NULL AND "leaseUntil" IS NULL AND scores IS NULL)
        OR (status = 'running' AND "claimToken" IS NOT NULL AND "leaseUntil" IS NOT NULL AND scores IS NULL)
        OR (status IN ('completed','failed') AND "claimToken" IS NULL AND "leaseUntil" IS NULL AND scores IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS agent_api_experiment_scorer_jobs_claim_idx
    ON agent_api_experiment_scorer_jobs ("createdAt",id) WHERE status IN ('pending','running');

-- crates/scarlett-server/src/api/factory-agent-api-api-datasets-managed.rs
CREATE TABLE IF NOT EXISTS agent_api_dataset_run_jobs (
        id TEXT PRIMARY KEY DEFAULT gen_random_uuid()::text,
        "experimentId" TEXT NOT NULL REFERENCES agent_api_experiments(id) ON DELETE CASCADE,
        "datasetId" TEXT NOT NULL,
        "itemId" TEXT NOT NULL,
        "itemDatasetVersion" INTEGER NOT NULL,
        input JSONB NOT NULL,
        "groundTruth" JSONB,
        metadata JSONB,
        "requestContext" JSONB,
        status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','running','succeeded','failed')),
        attempt INTEGER NOT NULL DEFAULT 0 CHECK (attempt >= 0),
        "claimToken" TEXT,
        "leaseUntil" TIMESTAMPTZ,
        "createdAt" TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
        "updatedAt" TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
        UNIQUE ("experimentId","itemId"),
        CHECK ((status='running' AND "claimToken" IS NOT NULL AND "leaseUntil" IS NOT NULL)
            OR (status<>'running' AND "claimToken" IS NULL AND "leaseUntil" IS NULL))
    );
CREATE INDEX IF NOT EXISTS agent_api_dataset_run_jobs_claim_idx ON agent_api_dataset_run_jobs("createdAt",id) WHERE status IN ('pending','running');

-- crates/scarlett-runtime/src/pg/workflow_history_import.rs
CREATE TABLE IF NOT EXISTS public.agent_api_workflow_v1_retired (source_schema text NOT NULL, workflow_name text NOT NULL, run_id text NOT NULL, source_row jsonb, snapshot_text text, displaced_native jsonb, imported boolean NOT NULL DEFAULT false, source_retired boolean NOT NULL DEFAULT false, retired_at timestamptz NOT NULL DEFAULT clock_timestamp(), PRIMARY KEY (source_schema, workflow_name, run_id));
