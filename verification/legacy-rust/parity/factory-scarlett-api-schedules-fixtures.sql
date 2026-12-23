INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES (
  'schedule-fixture',
  '{"type":"workflow","workflowId":"missing-workflow","inputData":{"fixture":true}}'::jsonb,
  '0 0 1 JAN *', 'UTC', 'paused', 4102444800000,
  1700000000000, 'run-fixture', 1700000000000, 1700000000000,
  '{"source":"oracle"}'::jsonb,
  NULL, NULL, NULL, NULL
);

INSERT INTO "scarlett_schedule_triggers" (
  "id", "schedule_id", "run_id", "scheduled_fire_at", "actual_fire_at",
  "outcome", "error", "trigger_kind", "parent_trigger_id", "metadata"
) VALUES (
  'trigger-fixture', 'schedule-fixture', 'run-fixture',
  1700000000000, 1700000000100, 'succeeded', NULL, 'manual', NULL,
  '{"source":"oracle"}'::jsonb
);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES (
  'schedule-run-fixture',
  '{"type":"workflow","workflowId":"code-agent-input-processor","inputData":{}}'::jsonb,
  '0 0 1 JAN *', 'UTC', 'active', 1798761600000,
  NULL, NULL, 1700000000000, 1700000000000, NULL,
  NULL, NULL, NULL, NULL
);
INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES (
  'schedule-agent-run-fixture',
  '{"type":"agent","agentId":"schedule-static-agent","prompt":"Reply with exactly: scheduled","providerOptions":{}}'::jsonb,
  '0 0 1 JAN *', 'UTC', 'active', 1798761600000,
  NULL, NULL, 1700000000000, 1700000000000, NULL,
  'agent', 'schedule-static-agent', NULL, NULL
);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES (
  'schedule-code-agent-run-fixture',
  '{"type":"agent","agentId":"code-agent","prompt":"Reply with exactly: scheduled","providerOptions":{}}'::jsonb,
  '0 0 1 JAN *', 'UTC', 'active', 1798761600000,
  NULL, NULL, 1700000000000, 1700000000000, NULL,
  'agent', 'code-agent', NULL, NULL
);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES (
  'schedule-code-agent-options-run-fixture',
  '{"type":"agent","agentId":"code-agent","prompt":"Reply with exactly: scheduled","providerOptions":{"openai":{"reasoningEffort":"low"}}}'::jsonb,
  '0 0 1 JAN *', 'UTC', 'active', 1798761600000,
  NULL, NULL, 1700000000000, 1700000000000, NULL,
  'agent', 'code-agent', NULL, NULL
);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES (
  'schedule-code-agent-thread-no-resource-run-fixture',
  '{"type":"agent","agentId":"code-agent","threadId":"oracle-thread","prompt":"Reply with exactly: scheduled","providerOptions":{}}'::jsonb,
  '0 0 1 JAN *', 'UTC', 'active', 1798761600000,
  NULL, NULL, 1700000000000, 1700000000000, NULL,
  'agent', 'code-agent', NULL, NULL
);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES (
  'schedule-invalid-cron-fixture',
  '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb,
  'not a cron', 'UTC', 'paused', 4102444800000,
  NULL, NULL, 1700000000000, 1700000000000, NULL,
  NULL, NULL, NULL, NULL
);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES (
  'schedule-code-agent-thread-resource-run-fixture',
  '{"type":"agent","agentId":"code-agent","threadId":"oracle-thread","resourceId":"oracle-resource","prompt":"Reply with exactly: scheduled","providerOptions":{}}'::jsonb,
  '0 0 1 JAN *', 'UTC', 'active', 1798761600000,
  NULL, NULL, 1700000000000, 1700000000000, NULL,
  'agent', 'code-agent', NULL, NULL
);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES (
  'schedule-code-agent-static-thread-run-fixture',
  '{"type":"agent","agentId":"schedule-static-agent","threadId":"oracle-thread","resourceId":"oracle-resource","prompt":"Reply with exactly: scheduled","providerOptions":{}}'::jsonb,
  '0 0 1 JAN *', 'UTC', 'active', 1798761600000,
  NULL, NULL, 1700000000000, 1700000000000, NULL,
  'agent', 'schedule-static-agent', NULL, NULL
);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES
  ('cron-err-count-many', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '* * * * * * * *', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-err-minute-range', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '60 * * * *', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-err-step-zero', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '*/0 * * * *', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-err-step-big', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '*/61 * * * *', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-err-name', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '* * * FOO *', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-err-nickname', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '@foo', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-err-illegal-char', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, 'a * * * *', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-err-nth', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '* * * * 1#6', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-err-weekday-range', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '* * * * 9#2', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-err-w-range', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '* * 32W * *', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES
  ('cron-next-last-day', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 12 L * * 2030', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-yearly-nickname', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '@yearly', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-nth-chain', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 0 * * 1#2#3 2030', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-empty-nth', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 0 * * 1# 2030', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-bad-timezone', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 * * *', 'Not/AZone', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-nearest-weekday', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 30 9 15W * * 2030', 'America/New_York', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-last-weekday', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 0 LW * * 2030', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-nth-weekday', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 9 * * 5#2 2030', 'Europe/Paris', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-last-weekday-of-month', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 9 * * 5L 2030', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-last-minus-three', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 */5 * L-3 * * 2030', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-sydney-dst', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 12 1 3 * 2030', 'Australia/Sydney', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-spring-gap', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 30 2 10 3 * 2030', 'America/New_York', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-fall-overlap', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 30 1 3 11 * 2030', 'America/New_York', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-legacy-and-range', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 9 1-5 * 1-5 2030', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-legacy-or-list', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 9 1,15 * 1 2030', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-sunday-zero', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 0 * * 0 2030', 'UTC', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-london-year', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 0 1 1 * 2031', 'Europe/London', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-step-dom', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 0 */10 * * 2030', 'Asia/Kolkata', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL),
  ('cron-next-leap-february', '{"type":"workflow","workflowId":"missing-workflow","inputData":{}}'::jsonb, '0 0 12 L 2 * 2032', 'Pacific/Auckland', 'paused', 4102444800000, NULL, NULL, 1700000000000, 1700000000000, NULL, NULL, NULL, NULL, NULL);

INSERT INTO "scarlett_schedules" (
  "id", "target", "cron", "timezone", "status", "next_fire_at",
  "last_fire_at", "last_run_id", "created_at", "updated_at", "metadata",
  "owner_type", "owner_id", "run_at", "end_at"
) VALUES
  ('schedule-workflow-builder-thread-run-fixture', '{"type":"agent","agentId":"workflow-builder","threadId":"oracle-thread","resourceId":"oracle-resource","prompt":"Reply with exactly: scheduled","providerOptions":{}}'::jsonb, '0 0 1 JAN *', 'UTC', 'active', 1798761600000, NULL, NULL, 1700000000000, 1700000000000, NULL, 'agent', 'workflow-builder', NULL, NULL),
  ('schedule-workflow-builder-missing-thread-run-fixture', '{"type":"agent","agentId":"workflow-builder","threadId":"missing-thread","resourceId":"oracle-resource","prompt":"Reply with exactly: scheduled","providerOptions":{}}'::jsonb, '0 0 1 JAN *', 'UTC', 'active', 1798761600000, NULL, NULL, 1700000000000, 1700000000000, NULL, 'agent', 'workflow-builder', NULL, NULL);

INSERT INTO "scarlett_threads" ("id", "resourceId", "title", "metadata", "createdAt", "updatedAt")
VALUES ('oracle-thread', 'oracle-resource', 'Oracle thread', NULL, now(), now());
