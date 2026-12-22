CREATE TABLE IF NOT EXISTS public.mastra_mcp_clients (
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
CREATE TABLE IF NOT EXISTS public.mastra_mcp_client_versions (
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
    ON public.mastra_mcp_client_versions ("mcpClientId", "versionNumber");
CREATE TABLE IF NOT EXISTS public.mastra_mcp_servers (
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
CREATE TABLE IF NOT EXISTS public.mastra_mcp_server_versions (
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
    ON public.mastra_mcp_server_versions ("mcpServerId", "versionNumber");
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
CREATE TABLE IF NOT EXISTS public.factory_attention_receipts (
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
        ALTER TABLE ONLY public.factory_attention_receipts ADD CONSTRAINT factory_attention_receipts_pkey PRIMARY KEY (id);
    END IF;
END $$;
CREATE INDEX IF NOT EXISTS factory_attention_receipts_source_idx
    ON public.factory_attention_receipts USING btree (org_id, factory_project_id, kind, source_id, occurrence);
CREATE UNIQUE INDEX IF NOT EXISTS factory_attention_receipts_user_source_unique
    ON public.factory_attention_receipts USING btree (org_id, factory_project_id, user_id, kind, source_id, occurrence);
CREATE INDEX IF NOT EXISTS factory_attention_receipts_user_state_idx
    ON public.factory_attention_receipts USING btree (org_id, factory_project_id, user_id, state);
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
CREATE TABLE IF NOT EXISTS public.mastra_channel_config (
    platform text NOT NULL,
    data jsonb NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT mastra_channel_config_pkey PRIMARY KEY (platform)
);
CREATE TABLE IF NOT EXISTS public.mastra_channel_installations (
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
    CONSTRAINT mastra_channel_installations_pkey PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS idx_channel_installations_platform_agent
    ON public.mastra_channel_installations USING btree (platform, "agentId");
CREATE UNIQUE INDEX IF NOT EXISTS idx_channel_installations_webhook
    ON public.mastra_channel_installations USING btree ("webhookId");
CREATE TABLE IF NOT EXISTS public.mastra_notifications (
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
    CONSTRAINT mastra_notifications_pkey PRIMARY KEY ("threadId", id)
);
CREATE INDEX IF NOT EXISTS idx_notifications_coalescing
    ON public.mastra_notifications USING btree
       ("threadId", source, kind, status, "agentId", "resourceId", "dedupeKey", "coalesceKey");
CREATE INDEX IF NOT EXISTS idx_notifications_due
    ON public.mastra_notifications USING btree (status, "deliverAt", "summaryAt");
CREATE INDEX IF NOT EXISTS idx_notifications_thread_status_updated
    ON public.mastra_notifications USING btree ("threadId", status, "updatedAt");
CREATE TABLE IF NOT EXISTS "mastra_workspaces" (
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
CREATE TABLE IF NOT EXISTS "mastra_workspace_versions" (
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
    ON "mastra_workspace_versions" ("workspaceId", "versionNumber");
CREATE TABLE IF NOT EXISTS "mastra_favorites" (
    "userId" TEXT NOT NULL,
    "entityType" TEXT NOT NULL,
    "entityId" TEXT NOT NULL,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "createdAtZ" TIMESTAMPTZ DEFAULT now(),
    PRIMARY KEY ("userId", "entityType", "entityId")
);
CREATE INDEX IF NOT EXISTS "idx_favorites_entity"
    ON "mastra_favorites" ("entityType", "entityId");
CREATE TABLE IF NOT EXISTS public.mastra_agent_versions (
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
    CONSTRAINT mastra_agent_versions_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS public.mastra_agents (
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
    CONSTRAINT mastra_agents_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS public.mastra_workflow_definitions (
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
    CONSTRAINT mastra_workflow_definitions_pkey PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS idx_workflow_definitions_status
    ON public.mastra_workflow_definitions USING btree (status);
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
CREATE TABLE IF NOT EXISTS public.mastra_prompt_blocks (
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
CREATE TABLE IF NOT EXISTS public.mastra_prompt_block_versions (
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
    ON public.mastra_prompt_block_versions ("blockId", "versionNumber");
CREATE TABLE IF NOT EXISTS public.mastra_skills (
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
CREATE TABLE IF NOT EXISTS public.mastra_skill_versions (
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
    ON public.mastra_skill_versions ("skillId", "versionNumber");
CREATE TABLE IF NOT EXISTS public.mastra_skill_blobs (
    hash text PRIMARY KEY NOT NULL,
    content text NOT NULL,
    size integer NOT NULL,
    "mimeType" text,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT NOW()
);
CREATE TABLE IF NOT EXISTS "mastra_datasets" (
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
CREATE TABLE IF NOT EXISTS "mastra_dataset_items" (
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
CREATE TABLE IF NOT EXISTS "mastra_dataset_versions" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "datasetId" TEXT NOT NULL,
    "version" INTEGER NOT NULL,
    "createdAt" TIMESTAMP WITHOUT TIME ZONE NOT NULL,
    "createdAtZ" TIMESTAMP WITH TIME ZONE DEFAULT now()
);
CREATE TABLE IF NOT EXISTS "mastra_experiments" (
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
CREATE TABLE IF NOT EXISTS "mastra_experiment_results" (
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
CREATE UNIQUE INDEX IF NOT EXISTS "mastra_experiment_results_scorer_job_fk_idx"
    ON "mastra_experiment_results" ("id","experimentId","itemId","attempt");
CREATE TABLE IF NOT EXISTS "mastra_experiment_scorer_jobs" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "experimentId" TEXT NOT NULL,
    "itemId" TEXT NOT NULL,
    attempt INTEGER NOT NULL CHECK (attempt >= 0),
    "resultId" TEXT NOT NULL REFERENCES "mastra_experiment_results"("id") ON DELETE CASCADE,
    "scorerIds" JSONB NOT NULL,
    "scorerVersions" JSONB,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','running','completed','failed')),
    "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL,
    "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL,
    UNIQUE ("experimentId","itemId",attempt),
    FOREIGN KEY ("resultId","experimentId","itemId",attempt) REFERENCES "mastra_experiment_results"("id","experimentId","itemId","attempt") ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS "mastra_experiment_scorer_jobs_claim_idx"
    ON "mastra_experiment_scorer_jobs" (status,"createdAt",id);
CREATE INDEX IF NOT EXISTS "idx_dataset_items_dataset_validto" ON "mastra_dataset_items" ("datasetId", "validTo");
CREATE INDEX IF NOT EXISTS "idx_dataset_items_dataset_version" ON "mastra_dataset_items" ("datasetId", "datasetVersion");
CREATE INDEX IF NOT EXISTS "idx_dataset_items_external_id_history" ON "mastra_dataset_items" ("datasetId", "externalId", "datasetVersion");
CREATE INDEX IF NOT EXISTS "idx_dataset_items_dataset_validto_deleted" ON "mastra_dataset_items" ("datasetId", "validTo", "isDeleted");
CREATE INDEX IF NOT EXISTS "idx_dataset_versions_dataset_version" ON "mastra_dataset_versions" ("datasetId", "version");
CREATE UNIQUE INDEX IF NOT EXISTS "idx_dataset_versions_dataset_version_unique" ON "mastra_dataset_versions" ("datasetId", "version");
CREATE INDEX IF NOT EXISTS "idx_datasets_org_project" ON "mastra_datasets" ("organizationId", "projectId");
CREATE INDEX IF NOT EXISTS "idx_datasets_candidate" ON "mastra_datasets" ("candidateKey", "candidateId");
CREATE INDEX IF NOT EXISTS "idx_dataset_items_org_project" ON "mastra_dataset_items" ("organizationId", "projectId");
CREATE INDEX IF NOT EXISTS "idx_experiments_datasetid" ON "mastra_experiments" ("datasetId");
CREATE INDEX IF NOT EXISTS "idx_experiments_grouping" ON "mastra_experiments" ("experimentSetId", "comparisonId", "variantId", "trialIndex");
CREATE INDEX IF NOT EXISTS "idx_experiment_results_experimentid" ON "mastra_experiment_results" ("experimentId");
CREATE UNIQUE INDEX IF NOT EXISTS "idx_experiment_results_exp_item_attempt" ON "mastra_experiment_results" ("experimentId", "itemId", "attempt");
CREATE INDEX IF NOT EXISTS "idx_experiments_org_project" ON "mastra_experiments" ("organizationId", "projectId");
CREATE INDEX IF NOT EXISTS "idx_experiment_results_org_project" ON "mastra_experiment_results" ("organizationId", "projectId");
CREATE INDEX IF NOT EXISTS "idx_experiment_results_tags_gin" ON "mastra_experiment_results" USING gin ("tags");
CREATE TABLE IF NOT EXISTS public.mastra_threads (
    id text PRIMARY KEY NOT NULL,
    "resourceId" text NOT NULL,
    title text NOT NULL,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
CREATE TABLE IF NOT EXISTS public.mastra_messages (
    id text PRIMARY KEY NOT NULL,
    thread_id text NOT NULL,
    content text NOT NULL,
    role text NOT NULL,
    type text NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "resourceId" text,
    "createdAtZ" timestamp with time zone DEFAULT now()
);
CREATE TABLE IF NOT EXISTS public.mastra_resources (
    id text PRIMARY KEY NOT NULL,
    "workingMemory" text,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
CREATE TABLE IF NOT EXISTS public.mastra_observational_memory (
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
CREATE TABLE IF NOT EXISTS public.mastra_memory_run_fences (
    "runId" text PRIMARY KEY NOT NULL,
    generation bigint NOT NULL,
    "ownerId" text NOT NULL,
    "retiredAt" bigint
);
CREATE INDEX IF NOT EXISTS mastra_threads_resourceid_createdat_idx
    ON public.mastra_threads ("resourceId", "createdAt" DESC);
CREATE INDEX IF NOT EXISTS mastra_threads_metadata_gin_idx
    ON public.mastra_threads USING gin (metadata jsonb_path_ops);
CREATE INDEX IF NOT EXISTS mastra_messages_thread_id_createdat_idx
    ON public.mastra_messages (thread_id, "createdAt" DESC);
CREATE INDEX IF NOT EXISTS idx_om_lookup_key
    ON public.mastra_observational_memory ("lookupKey");
CREATE TABLE IF NOT EXISTS "public"."mastra_background_tasks" (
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
CREATE INDEX IF NOT EXISTS "mastra_bg_tasks_status_created_at_idx"
    ON public.mastra_background_tasks (status, "createdAt");
CREATE INDEX IF NOT EXISTS "mastra_bg_tasks_agent_status_idx"
    ON public.mastra_background_tasks (agent_id, status);
CREATE INDEX IF NOT EXISTS "mastra_bg_tasks_thread_idx"
    ON public.mastra_background_tasks (thread_id, "createdAt");
CREATE INDEX IF NOT EXISTS "mastra_bg_tasks_tool_call_idx"
    ON public.mastra_background_tasks (tool_call_id);
CREATE TABLE IF NOT EXISTS "public"."mastra_schedules" (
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
CREATE INDEX IF NOT EXISTS "idx_mastra_schedules_status_next_fire"
    ON public.mastra_schedules (status, next_fire_at);
CREATE TABLE IF NOT EXISTS "public"."mastra_schedule_triggers" (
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
CREATE INDEX IF NOT EXISTS "idx_mastra_schedule_triggers_schedule_fire"
    ON public.mastra_schedule_triggers (schedule_id, actual_fire_at DESC);
CREATE TABLE IF NOT EXISTS public.mastra_scorer_definition_versions (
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
    CONSTRAINT mastra_scorer_definition_versions_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS public.mastra_scorer_definitions (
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
    CONSTRAINT mastra_scorer_definitions_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS public.mastra_scorers (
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
    CONSTRAINT mastra_scorers_pkey PRIMARY KEY (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_scorer_definition_versions_def_version
    ON public.mastra_scorer_definition_versions USING btree ("scorerDefinitionId", "versionNumber");
CREATE INDEX IF NOT EXISTS mastra_scores_trace_id_span_id_created_at_idx
    ON public.mastra_scorers USING btree ("traceId", "spanId", "createdAt" DESC);
CREATE TABLE IF NOT EXISTS public.mastra_thread_state (
    "threadId" text NOT NULL,
    type text NOT NULL,
    value jsonb NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    PRIMARY KEY ("threadId", type)
);
CREATE TABLE IF NOT EXISTS public.mastra_tool_provider_connections (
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
    ON public.mastra_tool_provider_connections USING btree ("authorId", "providerId", toolkit);
CREATE TABLE IF NOT EXISTS public.mastra_workflow_run_entries (
    workflow_name text NOT NULL,
    run_id text NOT NULL,
    seq integer NOT NULL,
    kind text NOT NULL,
    step_id text,
    payload jsonb,
    first_seq integer
);
CREATE TABLE IF NOT EXISTS public.mastra_workflow_run_owners (
    "runId" text NOT NULL,
    generation bigint NOT NULL,
    "ownerId" text NOT NULL,
    "leaseExpiresAt" bigint,
    "updatedAt" bigint NOT NULL
);
CREATE TABLE IF NOT EXISTS public.mastra_workflow_runs (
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
CREATE TABLE IF NOT EXISTS public.mastra_workflow_snapshot (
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
        SELECT 1 FROM pg_constraint WHERE conname = 'mastra_workflow_run_entries_pkey'
    ) THEN
        ALTER TABLE ONLY public.mastra_workflow_run_entries ADD CONSTRAINT mastra_workflow_run_entries_pkey PRIMARY KEY (workflow_name, run_id, seq);
    END IF;
END $$;
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'mastra_workflow_run_owners_pkey'
    ) THEN
        ALTER TABLE ONLY public.mastra_workflow_run_owners ADD CONSTRAINT mastra_workflow_run_owners_pkey PRIMARY KEY ("runId");
    END IF;
END $$;
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'mastra_workflow_runs_pkey'
    ) THEN
        ALTER TABLE ONLY public.mastra_workflow_runs ADD CONSTRAINT mastra_workflow_runs_pkey PRIMARY KEY (workflow_name, run_id);
    END IF;
END $$;
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'public_mastra_workflow_snapshot_workflow_name_run_id_key'
    ) THEN
        ALTER TABLE ONLY public.mastra_workflow_snapshot ADD CONSTRAINT public_mastra_workflow_snapshot_workflow_name_run_id_key UNIQUE (workflow_name, run_id);
    END IF;
END $$;
ALTER TABLE ONLY public.mastra_workflow_snapshot REPLICA IDENTITY USING INDEX public_mastra_workflow_snapshot_workflow_name_run_id_key;
CREATE INDEX IF NOT EXISTS mastra_workflow_run_entries_state_base_idx ON public.mastra_workflow_run_entries USING btree (((payload ->> 'workflowName'::text)), ((payload ->> 'runId'::text))) WHERE (kind = 'state-base'::text);
CREATE INDEX IF NOT EXISTS mastra_workflow_run_entries_step_idx ON public.mastra_workflow_run_entries USING btree (workflow_name, run_id, kind, step_id, seq);
CREATE INDEX IF NOT EXISTS mastra_workflow_runs_name_createdat_idx ON public.mastra_workflow_runs USING btree (workflow_name, "createdAt" DESC);
CREATE INDEX IF NOT EXISTS mastra_workflow_runs_name_status_createdat_idx ON public.mastra_workflow_runs USING btree (workflow_name, status, "createdAt" DESC);
CREATE INDEX IF NOT EXISTS mastra_workflow_runs_threadid_idx ON public.mastra_workflow_runs USING btree ("threadId");
CREATE INDEX IF NOT EXISTS mastra_workflow_snapshot_name_createdat_idx ON public.mastra_workflow_snapshot USING btree (workflow_name, "createdAt" DESC);
CREATE INDEX IF NOT EXISTS mastra_workflow_snapshot_name_status_createdat_idx ON public.mastra_workflow_snapshot USING btree (workflow_name, ((snapshot ->> 'status'::text)), "createdAt" DESC);
CREATE INDEX IF NOT EXISTS mastra_workflow_snapshot_threadid_idx ON public.mastra_workflow_snapshot USING btree (COALESCE((jsonb_path_query_first(snapshot, '$."context".*?(@."status" == "suspended")."suspendPayload"."__streamState"."messageList"."memoryInfo"."threadId"'::jsonpath) #>> '{}'::text[]), (snapshot #>> '{context,input,messageListState,memoryInfo,threadId}'::text[])));
