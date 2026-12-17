BEGIN;

DELETE FROM source_control_session_repositories WHERE id::text LIKE '5c000000-%';
DELETE FROM source_control_sessions WHERE id::text LIKE '5c000000-%';
DELETE FROM intake_org_settings WHERE org_id = 'local';
DELETE FROM factory_project_repositories WHERE id::text LIKE '5c000000-%';
DELETE FROM factory_project_source_control_connections WHERE id::text LIKE '5c000000-%';
DELETE FROM source_control_repositories WHERE id::text LIKE '5c000000-%';
DELETE FROM source_control_installations WHERE id::text LIKE '5c000000-%';
DELETE FROM factory_projects WHERE id::text LIKE '5c000000-%';

INSERT INTO source_control_installations (
  id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at
) VALUES
  ('5c000000-0000-4000-8000-0000000000a1', 'github', 'local', 'local', '9001', 'acme', 'Organization',
   '{"plan":"team"}', '2026-02-01 00:00:00.100000+00'),
  ('5c000000-0000-4000-8000-0000000000a2', 'gitlab', 'local', 'local', 'gl-77', 'acme-group', 'group',
   '{"tier":"premium"}', '2026-02-01 00:00:00.200000+00'),
  ('5c000000-0000-4000-8000-0000000000a3', 'github', 'other-org', 'other-user', '9009', 'other', 'Organization',
   '{}', '2026-02-01 00:00:00.300000+00');

INSERT INTO source_control_repositories (
  id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at
) VALUES
  ('5c000000-0000-4000-8000-0000000000b1', '5c000000-0000-4000-8000-0000000000a1', '7001', 'acme/alpha', 'main',
   '{"private":true,"owner":"acme"}', '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00'),
  ('5c000000-0000-4000-8000-0000000000b2', '5c000000-0000-4000-8000-0000000000a1', '7002', 'acme/beta', 'develop',
   '{"private":false,"owner":"acme"}', '2026-02-01 00:00:02+00', '2026-02-01 00:00:02+00'),
  ('5c000000-0000-4000-8000-0000000000b3', '5c000000-0000-4000-8000-0000000000a2', '8101', 'acme-group/gamma', 'main',
   '{"visibility":"private"}', '2026-02-01 00:00:03+00', '2026-02-01 00:00:03+00'),
  ('5c000000-0000-4000-8000-0000000000b4', '5c000000-0000-4000-8000-0000000000a3', '7009', 'other/foreign', 'main',
   '{}', '2026-02-01 00:00:04+00', '2026-02-01 00:00:04+00');

INSERT INTO factory_projects (
  id, org_id, created_by, name, description, default_model_id, model_scope, default_thinking_level,
  model_packs, default_model_pack_id, sandbox_working_directory, sandbox_settings,
  workspace_setup_command, active_template_id, active_template_heads, last_build_id,
  last_build_heads, last_build_inputs, last_build_attempted_at, last_push_build_at,
  build_start_uncertain, build_start_uncertain_since, build_on_push_enabled,
  build_push_debounce_minutes, self_review_enabled, auto_run_enabled,
  environment_backfilled_at, created_at, updated_at
) VALUES
  ('5c000000-0000-4000-8000-0000000000c1', 'local', 'local', 'Source control linked', NULL,
   'anthropic/claude-x', 'factory', 'high',
   '[]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-02-01 00:00:00+00', '2026-02-01 00:00:10+00', '2026-02-01 00:00:10+00'),
  ('5c000000-0000-4000-8000-0000000000c2', 'local', 'local', 'Source control bare', NULL,
   'anthropic/claude-x', 'factory', 'high',
   '[]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-02-01 00:00:00+00', '2026-02-01 00:00:11+00', '2026-02-01 00:00:11+00'),
  ('5c000000-0000-4000-8000-0000000000c3', 'other-org', 'other-user', 'Source control foreign', NULL,
   'anthropic/claude-x', 'factory', 'high',
   '[]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-02-01 00:00:00+00', '2026-02-01 00:00:12+00', '2026-02-01 00:00:12+00'),
  ('5c000000-0000-4000-8000-0000000000c4', 'local', 'local', 'Source control second', NULL,
   'anthropic/claude-x', 'factory', 'high',
   '[]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-02-01 00:00:13+00', '2026-02-01 00:00:13+00', '2026-02-01 00:00:13+00');

INSERT INTO factory_project_source_control_connections (
  id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at
) VALUES
  ('5c000000-0000-4000-8000-0000000000d1', '5c000000-0000-4000-8000-0000000000c1', 'github',
   '5c000000-0000-4000-8000-0000000000a1', 'local', '2026-02-02 10:00:00+00'),
  ('5c000000-0000-4000-8000-0000000000d2', '5c000000-0000-4000-8000-0000000000c1', 'gitlab',
   '5c000000-0000-4000-8000-0000000000a2', 'local', '2026-02-02 10:00:01+00'),
  ('5c000000-0000-4000-8000-0000000000d3', '5c000000-0000-4000-8000-0000000000c3', 'github',
   '5c000000-0000-4000-8000-0000000000a3', 'other-user', '2026-02-02 10:00:02+00'),
  ('5c000000-0000-4000-8000-0000000000d4', '5c000000-0000-4000-8000-0000000000c4', 'github',
   '5c000000-0000-4000-8000-0000000000a1', 'local', '2026-02-02 10:00:03+00');

INSERT INTO factory_project_repositories (
  id, connection_id, repository_id, branch, setup_command, teardown_command, position, in_environment,
  last_build_status, last_build_error, created_at, updated_at
) VALUES
  ('5c000000-0000-4000-8000-0000000000e1', '5c000000-0000-4000-8000-0000000000d1',
   '5c000000-0000-4000-8000-0000000000b1', 'main', 'make setup', 'make teardown', 1, true,
   'configured', NULL, '2026-02-02 10:01:00+00', '2026-02-02 10:01:00+00'),
  ('5c000000-0000-4000-8000-0000000000e2', '5c000000-0000-4000-8000-0000000000d2',
   '5c000000-0000-4000-8000-0000000000b3', NULL, NULL, NULL, 2, true,
   'unbuilt', NULL, '2026-02-02 10:01:01+00', '2026-02-02 10:01:01+00'),
  ('5c000000-0000-4000-8000-0000000000e3', '5c000000-0000-4000-8000-0000000000d4',
   '5c000000-0000-4000-8000-0000000000b2', NULL, NULL, NULL, 1, true,
   'configured', NULL, '2026-02-02 10:01:02+00', '2026-02-02 10:01:02+00');

INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch,
  title, visibility, created_at, updated_at
) VALUES
  ('5c000000-0000-4000-8000-0000000000fa', 'sc-fixture-session-local',
   '5c000000-0000-4000-8000-0000000000e1', '5c000000-0000-4000-8000-0000000000c1', 'local', 'local',
   'feature/one', 'main', 'Session one', 'org', '2026-02-03 10:00:00+00', '2026-02-03 10:00:00+00');

INSERT INTO source_control_session_repositories (
  id, session_id, project_repository_id, branch, change_request_id, change_request_url, pushed_at, created_at, updated_at
) VALUES
  ('5c000000-0000-4000-8000-0000000000f1', 'sc-fixture-session-local',
   '5c000000-0000-4000-8000-0000000000e1', 'feature/one', NULL, NULL,
   '2026-02-03 10:00:00+00', '2026-02-03 10:00:00+00', '2026-02-03 10:00:00+00');

COMMIT;
