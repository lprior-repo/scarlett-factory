BEGIN;

DO $$
BEGIN
  IF current_database() !~ '^scarlett_rust_parity(_[0-9]+_[0-9]+)?$' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
  IF to_regclass('factory_projects') IS NULL
     OR to_regclass('source_control_sessions') IS NULL
     OR to_regclass('source_control_installations') IS NULL
     OR to_regclass('source_control_repositories') IS NULL
     OR to_regclass('factory_work_item_sources') IS NULL
     OR to_regclass('factory_project_source_control_connections') IS NULL
     OR to_regclass('factory_project_repositories') IS NULL
     OR to_regclass('factory_work_items') IS NULL
     OR to_regclass('factory_board_items') IS NULL
     OR NOT EXISTS (SELECT 1 FROM factory_project_repositories WHERE id = 'e1000000-0000-4000-8000-000000000001') THEN
    RAISE EXCEPTION 'start the server once and load project-storage-fixtures.sql before session-rows-fixtures.sql';
  END IF;
END $$;

DELETE FROM source_control_sessions WHERE id IN (
  '76100000-0000-4000-8000-000000000001', '76100000-0000-4000-8000-000000000002',
  '76100000-0000-4000-8000-000000000003', '76100000-0000-4000-8000-000000000004',
  '76100000-0000-4000-8000-000000000005', '76100000-0000-4000-8000-000000000006',
  '76100000-0000-4000-8000-000000000007', '76100000-0000-4000-8000-000000000008',
  '76100000-0000-4000-8000-000000000011', '76100000-0000-4000-8000-000000000012',
  '76100000-0000-4000-8000-000000000013', '76100000-0000-4000-8000-000000000014',
  '76100000-0000-4000-8000-000000000016', '76100000-0000-4000-8000-000000000017',
  '76100000-0000-4000-8000-000000000021', '76100000-0000-4000-8000-000000000022',
  '76100000-0000-4000-8000-000000000023');
DELETE FROM factory_board_items WHERE id IN (
  '72100000-0000-4000-8000-000000000001', '72100000-0000-4000-8000-000000000002');
DELETE FROM factory_work_item_sources WHERE id IN (
  '73100000-0000-4000-8000-000000000011', '73100000-0000-4000-8000-000000000012',
  '73100000-0000-4000-8000-000000000013');
DELETE FROM factory_work_items WHERE id IN (
  '71100000-0000-4000-8000-000000000001', '71100000-0000-4000-8000-000000000002');
DELETE FROM factory_project_repositories WHERE id IN (
  'e1000000-0000-4000-8000-000000000011', 'e1000000-0000-4000-8000-000000000012',
  'e1000000-0000-4000-8000-000000000013', 'e1000000-0000-4000-8000-000000000014');
DELETE FROM factory_project_source_control_connections WHERE id IN (
  'd1000000-0000-4000-8000-000000000011', 'd1000000-0000-4000-8000-000000000012',
  'd1000000-0000-4000-8000-000000000013');
DELETE FROM source_control_repositories WHERE id IN (
  'c1000000-0000-4000-8000-000000000011', 'c1000000-0000-4000-8000-000000000012',
  'c1000000-0000-4000-8000-000000000013');
DELETE FROM source_control_installations WHERE id IN (
  'b1000000-0000-4000-8000-000000000011', 'b1000000-0000-4000-8000-000000000012');
DELETE FROM factory_projects WHERE id IN (
  'a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012');

INSERT INTO factory_projects (
  id, org_id, created_by, name, description, default_model_id, model_scope, default_thinking_level,
  model_packs, default_model_pack_id, sandbox_working_directory, sandbox_settings,
  workspace_setup_command, active_template_id, active_template_heads, last_build_id,
  last_build_heads, last_build_inputs, last_build_attempted_at, last_push_build_at,
  build_start_uncertain, build_start_uncertain_since, build_on_push_enabled,
  build_push_debounce_minutes, self_review_enabled, auto_run_enabled,
  environment_backfilled_at, created_at, updated_at
) VALUES
  ('a1000000-0000-4000-8000-000000000011', 'local', 'local', 'Session rows local', NULL,
   NULL, 'hybrid', 'high',
   NULL, NULL, NULL, '{}',
   NULL, NULL, NULL, NULL,
   NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   NULL, '2026-03-01 00:00:00+00', '2026-03-01 00:00:00+00'),
  ('a1000000-0000-4000-8000-000000000012', 'local', 'local', 'Session rows attached', NULL,
   NULL, 'hybrid', 'high',
   NULL, NULL, NULL, '{}',
   NULL, NULL, NULL, NULL,
   NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   NULL, '2026-03-01 00:00:00+00', '2026-03-06 00:00:00+00');

INSERT INTO source_control_installations (
  id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at
) VALUES
  ('b1000000-0000-4000-8000-000000000011', 'github', 'local', 'local', '1011', 'acme-rows', 'Organization', '{}', '2026-03-01 00:00:00+00'),
  ('b1000000-0000-4000-8000-000000000012', 'gitlab', 'local', 'local', '2011', 'acme-rows-gl', 'Group', '{}', '2026-03-01 00:00:00+00');

INSERT INTO source_control_repositories (
  id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at
) VALUES
  ('c1000000-0000-4000-8000-000000000011', 'b1000000-0000-4000-8000-000000000011', '5011', 'rows/alpha', 'main', '{}', '2026-03-01 00:00:00+00', '2026-03-01 00:00:00+00'),
  ('c1000000-0000-4000-8000-000000000012', 'b1000000-0000-4000-8000-000000000011', '5012', 'rows/beta', 'trunk', '{}', '2026-03-01 00:00:00+00', '2026-03-01 00:00:00+00'),
  ('c1000000-0000-4000-8000-000000000013', 'b1000000-0000-4000-8000-000000000012', '6011', 'rows-gl/alpha', 'develop', '{}', '2026-03-01 00:00:00+00', '2026-03-01 00:00:00+00');

INSERT INTO factory_project_source_control_connections (
  id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at
) VALUES
  ('d1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000011', 'github', 'b1000000-0000-4000-8000-000000000011', 'local', '2026-03-01 01:00:00+00'),
  ('d1000000-0000-4000-8000-000000000012', 'a1000000-0000-4000-8000-000000000011', 'gitlab', 'b1000000-0000-4000-8000-000000000012', 'local', '2026-03-01 01:00:00+00'),
  ('d1000000-0000-4000-8000-000000000013', 'a1000000-0000-4000-8000-000000000012', 'github', 'b1000000-0000-4000-8000-000000000011', 'local', '2026-03-01 01:00:00+00');

INSERT INTO factory_project_repositories (
  id, connection_id, repository_id, branch, setup_command, teardown_command, position, in_environment,
  last_build_status, last_build_error, created_at, updated_at
) VALUES
  ('e1000000-0000-4000-8000-000000000011', 'd1000000-0000-4000-8000-000000000011', 'c1000000-0000-4000-8000-000000000011', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-03-01 01:00:00+00', '2026-03-01 01:00:00+00'),
  ('e1000000-0000-4000-8000-000000000012', 'd1000000-0000-4000-8000-000000000011', 'c1000000-0000-4000-8000-000000000012', NULL, NULL, NULL, 2, false, 'unbuilt', NULL, '2026-03-01 01:00:00+00', '2026-03-01 01:00:00+00'),
  ('e1000000-0000-4000-8000-000000000013', 'd1000000-0000-4000-8000-000000000012', 'c1000000-0000-4000-8000-000000000013', 'develop', NULL, NULL, 1, false, 'unbuilt', NULL, '2026-03-01 01:00:00+00', '2026-03-01 01:00:00+00'),
  ('e1000000-0000-4000-8000-000000000014', 'd1000000-0000-4000-8000-000000000013', 'c1000000-0000-4000-8000-000000000011', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-03-01 01:00:00+00', '2026-03-01 01:00:00+00');

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('71100000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000012',
  'Attached card', '2026-03-02T00:00:00Z', '2026-03-06T00:00:00Z');

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, created_by, created_at, updated_at)
VALUES ('72100000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000012',
  '71100000-0000-4000-8000-000000000001', 'work', '["planning"]',
  '[{"stage":"planning","enteredAt":"2026-03-02T00:00:00Z","by":"local"}]',
  '{"planning":{"sessionId":"scarlett-rows-card-plan","threadId":"scarlett-rows-card-plan"},"execute":{"sessionId":"scarlett-rows-card-exec","threadId":"scarlett-rows-card-exec"}}',
  'local', '2026-03-02T00:00:00Z', '2026-03-06T00:00:00Z');

INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76100000-0000-4000-8000-000000000001', 'scarlett-rows-user-main',
   'e1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000011', 'local', 'local',
   'user/main-notes', 'main', 'User main notes', 'org', '2026-03-01 08:00:00+00', '2026-03-09 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000002', 'scarlett-rows-local-private',
   'e1000000-0000-4000-8000-000000000012', 'a1000000-0000-4000-8000-000000000011', 'local', 'local',
   'user/local-private', 'trunk', 'Local private', 'private', '2026-03-04 08:00:00+00', '2026-03-08 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000003', 'scarlett-rows-factory-plain',
   'e1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000011', 'local', 'factory-project:a1000000-0000-4000-8000-000000000011',
   'factory/build-1', 'main', 'Factory plain', 'org', '2026-03-05 08:00:00+00', '2026-03-07 12:00:00+00'),
  ('76100000-0000-4000-8000-000000000004', 'scarlett-rows-idle-tie',
   'e1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000011', 'local', 'local',
   'user/tie-a', 'main', NULL, 'org', '2026-03-05 08:00:00.0008+00', '2026-03-07 12:00:00.0008+00'),
  ('76100000-0000-4000-8000-000000000005', 'scarlett-rows-factory-gitlab',
   'e1000000-0000-4000-8000-000000000013', 'a1000000-0000-4000-8000-000000000011', 'local', 'factory-project:a1000000-0000-4000-8000-000000000011',
   'factory/gitlab-1', 'develop', 'Factory GitLab', 'org', '2026-03-02 08:00:00+00', '2026-03-06 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000006', 'scarlett-rows-peer-public',
   'e1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000011', 'local', 'peer-user',
   'user/peer-notes', 'main', 'Peer public', 'org', '2026-03-10 08:00:00+00', '2026-03-04 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000007', 'scarlett-rows-slack-thread',
   'e1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000011', 'local', 'peer-user',
   'slack/thread-1', 'main', 'Slack thread', 'org', '2026-03-07 08:00:00+00', '2026-03-03 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000008', 'scarlett-rows-factory-second',
   'e1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000011', 'local', 'factory-project:a1000000-0000-4000-8000-000000000011',
   'factory/build-2', 'main', 'Factory second', 'org', '2026-02-20 08:00:00+00', '2026-03-01 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000011', 'scarlett-rows-private-peer',
   'e1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000011', 'local', 'peer-user',
   'user/private-peer', 'main', 'Private peer', 'private', '2026-03-06 08:00:00+00', '2026-03-06 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000012', 'scarlett-rows-cross-org',
   'e1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000011', 'other-org', 'other-user',
   'user/cross-org', 'main', 'Cross org', 'org', '2026-03-06 08:00:00+00', '2026-03-06 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000013', 'scarlett-rows-orphan-link',
   'e1000000-0000-4000-8000-0000000000ff', 'a1000000-0000-4000-8000-000000000011', 'local', 'local',
   'user/orphan-link', 'main', 'Orphan link', 'org', '2026-03-06 08:00:00+00', '2026-03-06 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000014', 'scarlett-rows-foreign-link',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000011', 'local', 'local',
   'user/foreign-link', 'main', 'Foreign link', 'org', '2026-03-06 08:00:00+00', '2026-03-06 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000016', 'scarlett-rows-other-project',
   'e1000000-0000-4000-8000-000000000014', 'a1000000-0000-4000-8000-000000000011', 'local', 'local',
   'user/other-project', 'main', 'Other project link', 'org', '2026-03-06 08:00:00+00', '2026-03-06 08:00:00+00');

INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76100000-0000-4000-8000-000000000021', 'scarlett-rows-card-plan',
   'e1000000-0000-4000-8000-000000000014', 'a1000000-0000-4000-8000-000000000012', 'local', 'factory-project:a1000000-0000-4000-8000-000000000012',
   'factory/card-1', 'main', 'Card plan', 'org', '2026-03-02 08:00:00+00', '2026-03-05 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000022', 'scarlett-rows-card-exec',
   'e1000000-0000-4000-8000-000000000014', 'a1000000-0000-4000-8000-000000000012', 'local', 'local',
   'factory/card-1-exec', 'main', 'Card execute', 'org', '2026-03-03 08:00:00+00', '2026-03-06 08:00:00+00'),
  ('76100000-0000-4000-8000-000000000023', 'scarlett-rows-card-user',
   'e1000000-0000-4000-8000-000000000014', 'a1000000-0000-4000-8000-000000000012', 'local', 'local',
   'user/q-notes', 'main', 'Card user notes', 'org', '2026-03-04 08:00:00+00', '2026-03-04 08:00:00+00');

\if :{?SESSION_ROWS_PR}
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('71100000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000012',
  'Standalone pull request', '2026-03-08T00:00:00Z', '2026-03-09T00:00:00Z');

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, created_by, created_at, updated_at)
VALUES ('72100000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000012',
  '71100000-0000-4000-8000-000000000002', 'work', '["planning"]',
  '[{"stage":"planning","enteredAt":"2026-03-08T00:00:00Z","by":"local"}]',
  '{"planning":{"sessionId":"scarlett-rows-pr-standalone","threadId":"scarlett-rows-pr-standalone"}}',
  'local', '2026-03-08T00:00:00Z', '2026-03-09T00:00:00Z');

INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
  provider, integration_id, source_type, workspace_id, external_id, source_key, url, key,
  state, labels, role, metadata, created_at, updated_at)
VALUES
  ('73100000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000012',
   '71100000-0000-4000-8000-000000000002', 'github', 'github', 'pull-request', 'rows/alpha',
   'pull-request:rows/alpha#41', 'rows/alpha#41', 'https://github.com/rows/alpha/pull/41', '#41',
   'open', '[]', 'origin', '{"githubPullRequestNumber":41,"draft":true}', '2026-03-08T00:00:00Z', '2026-03-09T00:00:00Z'),
  ('73100000-0000-4000-8000-000000000012', 'local', 'a1000000-0000-4000-8000-000000000012',
   '71100000-0000-4000-8000-000000000001', 'github', 'github', 'issue', 'rows/alpha',
   'rows/alpha#42', 'rows/alpha#42', 'https://github.com/rows/alpha/issues/42', '#42',
   'open', '[]', 'origin', NULL, '2026-03-02T00:00:00Z', '2026-03-06T00:00:00Z'),
  ('73100000-0000-4000-8000-000000000013', 'local', 'a1000000-0000-4000-8000-000000000012',
   '71100000-0000-4000-8000-000000000001', 'github', 'github', 'pull-request', 'rows/alpha',
   'pull-request:rows/alpha#42', 'rows/alpha#42', 'https://github.com/rows/alpha/pull/42', '#42',
   'merged', '[]', 'attached', '{"githubPullRequestNumber":42}', '2026-03-02T00:01:00Z', '2026-03-06T00:01:00Z');

INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76100000-0000-4000-8000-000000000017', 'scarlett-rows-pr-standalone',
   'e1000000-0000-4000-8000-000000000014', 'a1000000-0000-4000-8000-000000000012', 'local',
   'factory-project:a1000000-0000-4000-8000-000000000012', 'factory/pr-41', 'main',
   'Standalone pull request', 'org', '2026-03-08T00:00:00Z', '2026-03-09T00:00:00Z');
\endif

UPDATE source_control_sessions
SET resources_migrated_at = created_at, visibility_checked_at = created_at
WHERE factory_project_id IN (
  'a1000000-0000-4000-8000-000000000011', 'a1000000-0000-4000-8000-000000000012')
  AND session_id LIKE 'scarlett-rows-%';

COMMIT;
