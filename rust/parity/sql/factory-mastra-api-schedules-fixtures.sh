# Verbatim SQL from factory-mastra-api-schedules-fixtures.sql. Usage: . sql/factory-mastra-api-schedules-fixtures.sh; factory_mastra_api_schedules_fixtures_sql | psql ...
factory_mastra_api_schedules_fixtures_sql() {
  cat <<'SQL'
INSERT INTO "mastra_schedules" (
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

INSERT INTO "mastra_schedule_triggers" (
  "id", "schedule_id", "run_id", "scheduled_fire_at", "actual_fire_at",
  "outcome", "error", "trigger_kind", "parent_trigger_id", "metadata"
) VALUES (
  'trigger-fixture', 'schedule-fixture', 'run-fixture',
  1700000000000, 1700000000100, 'succeeded', NULL, 'manual', NULL,
  '{"source":"oracle"}'::jsonb
);

INSERT INTO "mastra_schedules" (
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
INSERT INTO "mastra_schedules" (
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

INSERT INTO "mastra_schedules" (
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

INSERT INTO "mastra_schedules" (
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

INSERT INTO "mastra_schedules" (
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

INSERT INTO "mastra_schedules" (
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
SQL
}
