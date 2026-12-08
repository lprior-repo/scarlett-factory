# Verbatim SQL from project-delete-fixtures.sql. Usage: . sql/project-delete-fixtures.sh; project_delete_fixtures_sql | psql ...
project_delete_fixtures_sql() {
  sed "s|\${SCARLETT_PARITY_DB:-scarlett_rust_parity}|${SCARLETT_PARITY_DB:-scarlett_rust_parity}|g" <<'SQL'
-- Disposable-lab fixtures for the project delete replay. Run only through replay-project-delete.sh.
-- Requires the server to have created its schema once. Re-runnable: fixed rows are restored on each run.
-- d1 has no source-control link; d2 has one connection, one repository link and no sessions.
-- d3 belongs to another org and must be invisible to the local tenant.
BEGIN;

DO $$
BEGIN
  IF current_database() <> '${SCARLETT_PARITY_DB:-scarlett_rust_parity}'
     OR to_regclass('factory_projects') IS NULL
     OR to_regclass('source_control_installations') IS NULL
     OR to_regclass('source_control_repositories') IS NULL
     OR to_regclass('factory_project_source_control_connections') IS NULL
     OR to_regclass('factory_project_repositories') IS NULL
     OR to_regclass('intake_source_subscriptions') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END $$;

-- Session and board rows from a with-sessions run; removed so the base fixture stays session-free.
DELETE FROM factory_board_items WHERE id IN (
  'f6000000-0000-4000-8000-0000000000d2', 'f6000000-0000-4000-8000-0000000000d3');
DELETE FROM factory_work_items WHERE id IN (
  'f8000000-0000-4000-8000-0000000000d2', 'f8000000-0000-4000-8000-0000000000d3');
DELETE FROM source_control_session_repositories WHERE id IN (
  'f7000000-0000-4000-8000-0000000000d2', 'f7000000-0000-4000-8000-0000000000d3');
DELETE FROM source_control_sessions WHERE id IN (
  'f5000000-0000-4000-8000-0000000000d2', 'f5000000-0000-4000-8000-0000000000d3');

DELETE FROM intake_source_subscriptions WHERE id IN (
  '74000000-0000-4000-8000-0000000000d1', '74000000-0000-4000-8000-0000000000d2');
DELETE FROM factory_project_repositories WHERE id = 'e1000000-0000-4000-8000-0000000000d2';
DELETE FROM factory_project_source_control_connections WHERE id = 'd1000000-0000-4000-8000-0000000000d2';
DELETE FROM source_control_repositories WHERE id = 'c1000000-0000-4000-8000-0000000000d2';
DELETE FROM factory_projects WHERE id IN (
  'a1000000-0000-4000-8000-0000000000d1',
  'a1000000-0000-4000-8000-0000000000d2',
  'a1000000-0000-4000-8000-0000000000d3');

-- Installation 1 is shared with the project storage fixtures; identical values, so this is idempotent.
INSERT INTO source_control_installations (
  id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at
) VALUES
  ('b1000000-0000-4000-8000-000000000001', 'github', 'local', 'local', '1001', 'acme', 'Organization', '{}', '2026-01-01 00:00:00.100000+00')
ON CONFLICT (id) DO NOTHING;

INSERT INTO source_control_repositories (
  id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at
) VALUES
  ('c1000000-0000-4000-8000-0000000000d2', 'b1000000-0000-4000-8000-000000000001', '5902', 'acme/delete-target', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00');

INSERT INTO factory_projects (
  id, org_id, created_by, name, description, default_model_id, model_scope, default_thinking_level,
  model_packs, default_model_pack_id, sandbox_working_directory, sandbox_settings,
  workspace_setup_command, active_template_id, active_template_heads, last_build_id,
  last_build_heads, last_build_inputs, last_build_attempted_at, last_push_build_at,
  build_start_uncertain, build_start_uncertain_since, build_on_push_enabled,
  build_push_debounce_minutes, self_review_enabled, auto_run_enabled,
  environment_backfilled_at, created_at, updated_at
) VALUES
  ('a1000000-0000-4000-8000-0000000000d1', 'local', 'local', 'Delete target plain', NULL,
   'anthropic/claude-x', 'factory', 'high',
   '[]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:04+00', '2026-01-03 00:00:04+00'),
  ('a1000000-0000-4000-8000-0000000000d2', 'local', 'local', 'Delete target linked', NULL,
   'anthropic/claude-x', 'factory', 'high',
   '[]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:05+00', '2026-01-03 00:00:05+00'),
  ('a1000000-0000-4000-8000-0000000000d3', 'other-org', 'other-user', 'Delete target foreign', NULL,
   'anthropic/claude-x', 'factory', 'high',
   '[]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:06+00', '2026-01-03 00:00:06+00');

INSERT INTO factory_project_source_control_connections (
  id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at
) VALUES
  ('d1000000-0000-4000-8000-0000000000d2', 'a1000000-0000-4000-8000-0000000000d2', 'github', 'b1000000-0000-4000-8000-000000000001', 'local', '2026-01-03 10:00:00+00');

INSERT INTO factory_project_repositories (
  id, connection_id, repository_id, branch, setup_command, teardown_command, position, in_environment,
  last_build_status, last_build_error, created_at, updated_at
) VALUES
  ('e1000000-0000-4000-8000-0000000000d2', 'd1000000-0000-4000-8000-0000000000d2', 'c1000000-0000-4000-8000-0000000000d2', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-01-03 10:00:01+00', '2026-01-03 10:00:01+00');

INSERT INTO intake_source_subscriptions
  (id, org_id, integration_id, source_id, factory_project_id, labels, created_at, updated_at)
VALUES
  ('74000000-0000-4000-8000-0000000000d1', 'local', 'github', 'fixture-delete-plain',
   'a1000000-0000-4000-8000-0000000000d1', '["Delete"]',
   '2026-01-01T00:00:00.000100Z', '2026-01-01T00:00:00.000100Z'),
  ('74000000-0000-4000-8000-0000000000d2', 'local', 'github', 'fixture-delete-linked',
   'a1000000-0000-4000-8000-0000000000d2', '["Delete"]',
   '2026-01-01T00:00:00.000200Z', '2026-01-01T00:00:00.000200Z');

COMMIT;
SQL
}

# Session and board rows for the with-sessions replay. Loaded only after project_delete_fixtures_sql.
project_delete_session_fixtures_sql() {
  cat <<'SQL'
BEGIN;

-- Local session on the linked repository, referenced by a board item and a session-link row.
-- A foreign-org session on the same repository is removed by connection cleanup without retirement.
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch,
  title, visibility, sandbox_id, created_at, updated_at
) VALUES
  ('f5000000-0000-4000-8000-0000000000d2', 'fixture-delete-session-local', 'e1000000-0000-4000-8000-0000000000d2',
   'a1000000-0000-4000-8000-0000000000d2', 'local', 'local', 'feature/delete', 'main',
   'Delete local session', 'private', NULL, '2026-01-03T10:00:02Z', '2026-01-03T10:00:02Z'),
  ('f5000000-0000-4000-8000-0000000000d3', 'fixture-delete-session-foreign', 'e1000000-0000-4000-8000-0000000000d2',
   'a1000000-0000-4000-8000-0000000000d2', 'other-org', 'other-user', 'feature/foreign', 'main',
   'Delete foreign session', 'private', NULL, '2026-01-03T10:00:03Z', '2026-01-03T10:00:03Z');

INSERT INTO source_control_session_repositories (
  id, session_id, project_repository_id, branch, change_request_id, change_request_url,
  pushed_at, created_at, updated_at
) VALUES
  ('f7000000-0000-4000-8000-0000000000d2', 'fixture-delete-session-local', 'e1000000-0000-4000-8000-0000000000d2',
   'feature/delete', NULL, NULL, '2026-01-03T10:00:02Z', '2026-01-03T10:00:02Z', '2026-01-03T10:00:02Z'),
  ('f7000000-0000-4000-8000-0000000000d3', 'fixture-delete-session-foreign', 'e1000000-0000-4000-8000-0000000000d2',
   'feature/foreign', NULL, NULL, '2026-01-03T10:00:03Z', '2026-01-03T10:00:03Z', '2026-01-03T10:00:03Z');

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES
  ('f8000000-0000-4000-8000-0000000000d2', 'local', 'a1000000-0000-4000-8000-0000000000d2', 'Delete fixture local', '2026-01-03T10:00:04Z', '2026-01-03T10:00:04Z'),
  ('f8000000-0000-4000-8000-0000000000d3', 'other-org', 'a1000000-0000-4000-8000-0000000000d3', 'Delete fixture foreign', '2026-01-03T10:00:04Z', '2026-01-03T10:00:04Z');
INSERT INTO factory_board_items (
  id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions,
  created_by, created_at, updated_at
) VALUES
  ('f6000000-0000-4000-8000-0000000000d2', 'local', 'a1000000-0000-4000-8000-0000000000d2',
   'f8000000-0000-4000-8000-0000000000d2', NULL, '["open"]', '[]',
   '{"local":{"sessionId":"fixture-delete-session-local"},"kept":{"sessionId":"fixture-delete-session-kept"}}',
   'local', '2026-01-03T10:00:04Z', '2026-01-03T10:00:04Z'),
  ('f6000000-0000-4000-8000-0000000000d3', 'other-org', 'a1000000-0000-4000-8000-0000000000d3',
   'f8000000-0000-4000-8000-0000000000d3', NULL, '["open"]', '[]',
   '{"foreign":{"sessionId":"fixture-delete-session-foreign"}}',
   'other-user', '2026-01-03T10:00:04Z', '2026-01-03T10:00:04Z');

COMMIT;
SQL
}
