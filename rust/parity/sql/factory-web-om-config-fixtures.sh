#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" <<'SQL'
DELETE FROM memory_settings;
INSERT INTO memory_settings (id, org_id, user_id, observer_model_id, reflector_model_id, observation_threshold, reflection_threshold, observe_attachments, created_at, updated_at)
VALUES
  ('6d0f0000-0000-4000-8000-000000000001', 'local', 'factory-project:7d0f0000-0000-4000-8000-000000000001', 'synthetic/project-observer', NULL, 7777, 8888, '"on"'::jsonb, now(), now());
INSERT INTO factory_projects (
  id, org_id, created_by, name, description, default_model_id, model_scope, default_thinking_level,
  model_packs, default_model_pack_id, sandbox_working_directory, sandbox_settings,
  workspace_setup_command, active_template_id, active_template_heads, last_build_id,
  last_build_heads, last_build_inputs, last_build_attempted_at, last_push_build_at,
  build_start_uncertain, build_start_uncertain_since, build_on_push_enabled,
  build_push_debounce_minutes, self_review_enabled, auto_run_enabled,
  environment_backfilled_at, created_at, updated_at
) VALUES
  ('7d0f0000-0000-4000-8000-000000000001', 'local', 'local', 'OM config synthetic', 'OM config fixture',
   'synthetic/project-default', 'hybrid', 'high',
   NULL, NULL, '/workspace/om-config', '{}',
   NULL, NULL, NULL, NULL,
   NULL, NULL, NULL, NULL,
   false, NULL, false,
   30, false, false,
   NULL, now(), now());
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('om-config-thread', 'local', 'OM config thread synthetic', '{"currentModelId":"synthetic/thread-model"}'::jsonb, now(), now()),
  ('om-config-google-thread', 'local', 'OM config google thread synthetic', '{"currentModelId":"google/gemini-2.5-flash"}'::jsonb, now(), now());
INSERT INTO factory_projects (
  id, org_id, created_by, name, description, default_model_id, model_scope, default_thinking_level,
  sandbox_working_directory, sandbox_settings, build_push_debounce_minutes, created_at, updated_at
) VALUES
  ('7d0f0000-0000-4000-8000-000000000002', 'local', 'local', 'OM config factory scoped', 'OM config org fixture',
   'synthetic/org-default', 'org', 'medium', '/workspace/om-config-org', '{}', 30, now(), now());
INSERT INTO factory_project_source_control_connections
  (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at)
VALUES
  ('9d0f0000-0000-4000-8000-000000000001', '7d0f0000-0000-4000-8000-000000000001', 'github', '9b000000-0000-4000-8000-000000000001', 'local', now()),
  ('9d0f0000-0000-4000-8000-000000000002', '7d0f0000-0000-4000-8000-000000000002', 'github', '9b000000-0000-4000-8000-000000000001', 'local', now());
INSERT INTO factory_project_repositories
  (id, connection_id, repository_id, branch, position, in_environment, last_build_status, created_at, updated_at)
VALUES
  ('9e0f0000-0000-4000-8000-000000000001', '9d0f0000-0000-4000-8000-000000000001', '9c000000-0000-4000-8000-000000000001', 'main', 1, true, 'configured', now(), now()),
  ('9e0f0000-0000-4000-8000-000000000002', '9d0f0000-0000-4000-8000-000000000002', '9c000000-0000-4000-8000-000000000002', 'main', 1, true, 'configured', now(), now());
INSERT INTO source_control_sessions
  (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, visibility, created_at, updated_at)
VALUES
  ('9f0f0000-0000-4000-8000-000000000001', 'om-config-scoped-thread', '9e0f0000-0000-4000-8000-000000000001', '7d0f0000-0000-4000-8000-000000000001', 'local', 'local', 'om-config/branch', 'main', 'org', now(), now()),
  ('9f0f0000-0000-4000-8000-000000000002', 'om-config-org-thread', '9e0f0000-0000-4000-8000-000000000002', '7d0f0000-0000-4000-8000-000000000002', 'local', 'local', 'om-config/org-branch', 'main', 'org', now(), now()),
  ('9f0f0000-0000-4000-8000-000000000003', 'om-config-foreign-thread', '9e0f0000-0000-4000-8000-000000000001', '7d0f0000-0000-4000-8000-000000000001', 'other-org', 'local', 'om-config/foreign', 'main', 'org', now(), now());
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('om-config-scoped-thread', 'local', 'Scoped synthetic', '{"currentModelId":"google/gemini-2.5-flash"}'::jsonb, now(), now()),
  ('om-config-org-thread', 'local', 'Org synthetic', '{"currentModelId":"anthropic/claude-sonnet-4-5"}'::jsonb, now(), now()),
  ('om-config-foreign-thread', 'local', 'Foreign synthetic', '{}', now(), now());
INSERT INTO model_provider_credentials (id, org_id, user_id, provider, type, data, created_at, updated_at)
VALUES ('8d0f0000-0000-4000-8000-000000000051', 'local', NULL, 'google', 'api_key',
        '{"type":"api_key","key":"synthetic-not-valid"}'::json, now(), now());
INSERT INTO custom_providers
  (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
VALUES ('8d0f0000-0000-4000-8000-000000000060', 'local', 'local', 'om-config-custom', 'OM config custom',
   'http://127.0.0.1:9/not-called', 'custom-synthetic-key', '[]'::json, '["om-custom-model"]', now(), now());
SQL
