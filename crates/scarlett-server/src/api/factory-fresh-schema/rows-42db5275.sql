-- Rows as the server at commit 42db5275 stored them. Test fixture: the JSON follows its writers,
-- named above each group (crates/scarlett-server/src/api unless given in full).

INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
    VALUES ('00000000-0000-4000-8000-000000000093', 'local', 'local', 'Old project', now(), now());

-- factory-mastra-api-responses/storage.rs (thread-1);
-- factory-mastra-api-agent-controller-lifecycle.rs, factory-gitlab-delivery.rs and
-- scarlett-runtime/src/observation/observe/thread_metadata.rs (thread-2)
INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
    ('thread-1', 'local', 'First', NULL, now(), now()),
    ('thread-2', '00000000-0000-4000-8000-000000000093', 'Second', '{
        "ownerId": "mastra-code", "createdBy": "mastra-code", "currentModeId": "build",
        "currentModelId": "openai/gpt-4o-mini", "modelPersistenceVersion": 2,
        "mastra": {
            "om": {"currentTask": "Fix the build", "suggestedResponse": "Done.", "extracted": {},
                   "lastObservedMessageCursor": {"createdAt": "2026-12-19T10:00:00.000Z", "id": "typed"}},
            "stateSignals": {"work-item": {"currentCacheKey": "a1", "currentMode": "snapshot",
                "version": 3, "lastSignalId": "s3", "lastSnapshotSignalId": "s3",
                "updatedAt": "2026-12-19T10:00:00.000Z", "activeCopies": []}}}}', now(), now());

-- factory-mastra-api-responses/record.rs
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "resourceId") VALUES
    ('question', 'thread-1', '{"format":2,"parts":[{"type":"text","text":"hello"}]}',
     'user', 'v2', now(), 'local'),
    ('answer', 'thread-1', '{"format":2,"parts":[{"type":"text","text":"hi there"}],"metadata":{"mastra":{"response":{"agentId":"agent","model":"openai/gpt-4o-mini","createdAt":1797674196,"completedAt":1797674197,"status":"completed","usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5,"input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":0}},"providerOptions":{"openai":{"responseId":"resp_1"}},"tools":[],"store":true,"messageIds":["answer"],"outputItems":[{"id":"answer","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"hi there","annotations":[],"logprobs":[]}]}]}}}}',
     'assistant', 'v2', now(), 'local');
-- scarlett-runtime/src/turn/controller_rows.rs (typed);
-- factory-mastra-api-agent-generate/memory.rs (worked). The tool result holds a user's own "mastra" key.
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "resourceId") VALUES
    ('typed', 'thread-2', '{"format":2,"parts":[{"type":"text","text":"Fix the build","createdAt":1797674196000,"providerMetadata":{"mastra":{"tokenEstimate":{"v":1,"source":"o200k_base","key":"k","tokens":3}}}}],"providerMetadata":{"mastra":{"author":{"id":"local","name":"Local user"}}},"metadata":{"signal":{"id":"typed","type":"user","tagName":"user"}}}',
     'signal', 'user', now(), '00000000-0000-4000-8000-000000000093'),
    ('worked', 'thread-2', '{"format":2,"parts":[{"type":"tool-invocation","toolInvocation":{"state":"result","toolCallId":"c1","toolName":"read","args":{"path":"package.json","limit":5},"result":{"mastra":{"build":true}}},"providerMetadata":{"mastra":{"modelOutput":{"type":"text","value":"shortened"}}}}],"metadata":{"mastra":{"responseBoundary":true}}}',
     'assistant', 'v2', now(), '00000000-0000-4000-8000-000000000093');
INSERT INTO mastra_responses (response_id, conversation_id, agent_id, member_count)
    VALUES ('answer', 'thread-1', 'agent', 2);
INSERT INTO mastra_response_members (message_id, response_id, ordinal, role, content)
    SELECT id, 'answer', CASE id WHEN 'question' THEN 1 ELSE 2 END, role, content
    FROM mastra_messages WHERE thread_id = 'thread-1';

INSERT INTO mastra_agents (id, status, "activeVersionId", visibility, "createdAt", "updatedAt")
    VALUES ('agent', 'published', 'agent-v1', 'public', now(), now());
INSERT INTO mastra_agent_versions
        (id, "agentId", "versionNumber", name, instructions, model, "createdAt")
    VALUES ('agent-v1', 'agent', 1, 'Agent', 'Help.',
            '{"provider":"openai","name":"gpt-4o-mini"}', now());

INSERT INTO mastra_tool_provider_connections
        ("authorId", "providerId", "connectionId", toolkit, scope, "createdAt", "updatedAt")
    VALUES ('author', 'provider', 'connection', 'oauth', 'user', now(), now());
INSERT INTO scarlett_provider_accounts ("authorId", "providerId", "connectionId", account_id)
    VALUES ('author', 'provider', 'connection', 'account');
INSERT INTO mastra_workspace_versions
        (id, "workspaceId", "versionNumber", name, "operationTimeout", "createdAt")
    VALUES ('version', 'workspace', 1, 'one', 45000, now());

-- factory-mastra-api-stored-resources.rs
INSERT INTO mastra_prompt_blocks (id, status, "activeVersionId", metadata, "createdAt", "updatedAt")
    VALUES ('house-style', 'published', 'house-style-v1',
            '{"tag":"kept","mastra.resourceId":"local"}', now(), now());
INSERT INTO mastra_prompt_block_versions (id, "blockId", "versionNumber", name, content, "createdAt")
    VALUES ('house-style-v1', 'house-style', 1, 'House style', 'Be brief.', now());

-- factory-gitlab-delivery.rs
INSERT INTO mastra_schedules (id, target, cron, status, next_fire_at, created_at, updated_at, metadata)
    VALUES ('__mastra_notification_dispatch',
            '{"type":"workflow","inputData":{"limit":100},"workflowId":"__mastra_notification_dispatcher"}',
            '*/1 * * * *', 'active', 60000, 1, 1, '{"feature":"notifications","internal":true}');

-- factory-observability-store.rs, factory-dispatch-telemetry-settlement.rs
CREATE TABLE scarlett_observability_events (
    kind text NOT NULL CHECK (kind IN ('metric','log','score','feedback')),
    id text NOT NULL,
    payload jsonb NOT NULL CHECK (jsonb_typeof(payload)='object'),
    timestamp timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY(kind, id)
);
INSERT INTO scarlett_observability_events (kind, id, payload, timestamp) VALUES
    ('metric', 'm1', '{"metricId":"m1","traceId":"trace","spanId":"root","name":"mastra_model_total_input_tokens","value":13}', '2026-02-10T00:00:20Z'),
    ('metric', 'm2', '{"metricId":"m2","traceId":"trace","spanId":"root","name":"mastra_model_total_output_tokens","value":7}', '2026-02-10T00:00:20Z');
INSERT INTO mastra_ai_spans ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "endedAt", "createdAt")
    VALUES ('trace', 'root', 'Old run', 'agent_run', false,
            '2026-02-10 00:00:10', '2026-02-10 00:00:15', '2026-02-10 00:00:10');

-- factory-mastra-api-datasets-item-writes.rs
INSERT INTO mastra_datasets (id, name, version, "createdAt", "updatedAt")
    VALUES ('dataset', 'Refunds', 1, now(), now());
INSERT INTO mastra_dataset_versions (id, "datasetId", version, "createdAt")
    VALUES ('dataset-v1', 'dataset', 1, now());
INSERT INTO mastra_dataset_items
        (id, "datasetId", "datasetVersion", "externalId", "isDeleted", input, "requestContext", "createdAt", "updatedAt")
    VALUES ('item', 'dataset', 1, 'case-1', false, '{"prompt":"refund"}', '{
        "user": {"id":"local","name":"Local user","organizationId":"local","organizationMembershipIds":[]},
        "mastra__messageAuthor": {"id":"local","name":"Local user"}, "factoryInteractive": true}', now(), now());

INSERT INTO factory_run_bindings
        (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id, session_id,
         branch, status, created_at)
    VALUES ('00000000-0000-4000-8000-000000000094', 'local', '00000000-0000-4000-8000-000000000093',
            'legacy-work', 'work', 'legacy-thread', '00000000-0000-4000-8000-000000000093',
            'legacy-session', 'main', 'active', now());

-- factory-stored-workflow-write.rs, factory-workflow-dynamic-run.rs
INSERT INTO mastra_workflow_definitions
        (id, "inputSchema", "outputSchema", graph, status, source, "createdAt", "updatedAt")
    VALUES ('owner-report', '{"type":"object"}', '{"type":"object"}',
        '[{"type":"mapping","id":"owner","mapConfig":"{\"owner\":{\"requestContextPath\":\"mastra__resourceId\"}}"}]',
        'active', 'stored', now(), now());
INSERT INTO mastra_workflow_runs
        (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq", "startStateSeq", "stateShared", "stateSeq",
         "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt")
    SELECT id, 'waiting', '00000000-0000-4000-8000-000000000093', 'legacy-thread', 'pending', jsonb_build_object('runId', 'waiting', 'status', 'pending',
        'requestContext', '{}'::jsonb, 'serializedStepGraph', graph), 0, 0, false, 0, 0, 0, 'token', now(), now()
    FROM mastra_workflow_definitions;

-- factory-mastra-api-workflows-execution.rs: a finished run of the input processors
WITH step AS (
    SELECT id, ordinal FROM unnest(ARRAY['processor:task-state', 'processor:goal-state',
        'processor:factory-environment', 'processor:factory-sessions', 'processor:factory-phase',
        'processor:factory-work-item', 'processor:plan-rejection-abort', 'processor:agents-md-injector',
        'processor:mastracode-account-start-notice']) WITH ORDINALITY AS s(id, ordinal)
), run AS (
    INSERT INTO mastra_workflow_runs
        (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq", "startStateSeq", "stateShared", "stateSeq",
         "statePatchCount", "statePatchBytes", "stateBytes", "runToken", "createdAt", "updatedAt")
    SELECT 'code-agent-input-processor', 'processed', '00000000-0000-4000-8000-000000000093', 'legacy-thread', 'success', jsonb_build_object(
        'runId', 'processed', 'status', 'success', 'timestamp', 1797674196000, 'requestContext', '{}'::jsonb,
        'stepExecutionPath', jsonb_agg(id ORDER BY ordinal), 'activePaths', '[8]'::jsonb,
        'activeStepsPath', '{}'::jsonb, 'suspendedPaths', '{}'::jsonb, 'resumeLabels', '{}'::jsonb,
        'waitingPaths', '{}'::jsonb, 'serializedStepGraph', jsonb_agg(jsonb_build_object('type', 'step',
            'step', jsonb_build_object('id', id, 'component', 'PROCESSOR', 'canSuspend', false,
                                       'description', replace(id, 'processor:', 'Processor '))) ORDER BY ordinal),
        '__scarlettNativeProcessor', true, 'result', '{"phase":"input","messages":[]}'::jsonb),
        11, 11, false, 11, 0, 0, 2, 'token', now(), now()
    FROM step
)
INSERT INTO mastra_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload)
    SELECT 'code-agent-input-processor', 'processed', ordinal + 1, 'step', id,
        '{"status":"success","output":{"phase":"input","messages":[]},"startedAt":1,"endedAt":2}'::jsonb
    FROM step
    UNION ALL SELECT 'code-agent-input-processor', 'processed', 1, 'step', 'input',
        '{"phase":"input","messages":[]}'
    UNION ALL SELECT 'code-agent-input-processor', 'processed', 11, 'state', NULL, '{}';
