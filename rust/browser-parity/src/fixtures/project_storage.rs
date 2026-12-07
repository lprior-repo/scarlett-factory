//! Verbatim SQL for the project-storage parity fixture.

pub const SQL: &str = r#"-- Disposable-lab fixtures for the populated GET /web/factory/projects differential.
-- Run only through the Rust project-storage-parity binary, which guards the database.
-- Requires the server to have created its schema once (factory_projects and source-control tables).
-- Re-runnable: fixed ids are deleted and inserted again. Timestamps are fixed so both servers see identical bytes.

BEGIN;

DO $$
BEGIN
  IF to_regclass('factory_projects') IS NULL
     OR to_regclass('source_control_installations') IS NULL
     OR to_regclass('source_control_repositories') IS NULL
     OR to_regclass('factory_project_source_control_connections') IS NULL
     OR to_regclass('factory_project_repositories') IS NULL
     OR to_regclass('queue_health_settings') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END $$;

-- Remove only this fixture's rows, children first.
DELETE FROM intake_source_subscriptions WHERE id IN (
  '74000000-0000-4000-8000-000000000001', '74000000-0000-4000-8000-000000000002',
  '74000000-0000-4000-8000-000000000003', '74000000-0000-4000-8000-000000000004');
DELETE FROM intake_org_settings WHERE id IN (
  '75000000-0000-4000-8000-000000000001', '75000000-0000-4000-8000-000000000002');
DELETE FROM factory_work_item_sources WHERE work_item_id IN (
  '71000000-0000-4000-8000-000000000001', '71000000-0000-4000-8000-000000000002',
  '71000000-0000-4000-8000-000000000003', '71000000-0000-4000-8000-000000000004');
DELETE FROM factory_board_items WHERE id IN (
  '72000000-0000-4000-8000-000000000001', '72000000-0000-4000-8000-000000000002',
  '72000000-0000-4000-8000-000000000003', '72000000-0000-4000-8000-000000000004');
DELETE FROM factory_work_items WHERE id IN (
  '71000000-0000-4000-8000-000000000001', '71000000-0000-4000-8000-000000000002',
  '71000000-0000-4000-8000-000000000003', '71000000-0000-4000-8000-000000000004');
DELETE FROM queue_health_settings WHERE id IN (
  'f1000000-0000-4000-8000-000000000001', 'f1000000-0000-4000-8000-000000000002',
  'f1000000-0000-4000-8000-000000000003', 'f1000000-0000-4000-8000-000000000004',
  'f1000000-0000-4000-8000-000000000005', 'f1000000-0000-4000-8000-000000000006',
  'f1000000-0000-4000-8000-000000000007');
DELETE FROM factory_project_repositories WHERE id IN (
  'e1000000-0000-4000-8000-000000000001', 'e1000000-0000-4000-8000-000000000002',
  'e1000000-0000-4000-8000-000000000003', 'e1000000-0000-4000-8000-000000000004',
  'e1000000-0000-4000-8000-000000000005', 'e1000000-0000-4000-8000-000000000006',
  'e1000000-0000-4000-8000-000000000007', 'e1000000-0000-4000-8000-000000000008',
  'e1000000-0000-4000-8000-000000000009');
DELETE FROM factory_project_source_control_connections WHERE id IN (
  'd1000000-0000-4000-8000-000000000001', 'd1000000-0000-4000-8000-000000000002',
  'd1000000-0000-4000-8000-000000000003', 'd1000000-0000-4000-8000-000000000004',
  'd1000000-0000-4000-8000-000000000005', 'd1000000-0000-4000-8000-000000000006',
  'd1000000-0000-4000-8000-000000000007', 'd1000000-0000-4000-8000-000000000008',
  'd1000000-0000-4000-8000-000000000009');
DELETE FROM source_control_repositories WHERE id IN (
  'c1000000-0000-4000-8000-000000000001', 'c1000000-0000-4000-8000-000000000002',
  'c1000000-0000-4000-8000-000000000003', 'c1000000-0000-4000-8000-000000000004',
  'c1000000-0000-4000-8000-000000000005');
DELETE FROM source_control_installations WHERE id IN (
  'b1000000-0000-4000-8000-000000000001', 'b1000000-0000-4000-8000-000000000002',
  'b1000000-0000-4000-8000-000000000003', 'b1000000-0000-4000-8000-000000000004',
  'b1000000-0000-4000-8000-000000000005');
DELETE FROM factory_projects WHERE id IN (
  'a1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000002',
  'a1000000-0000-4000-8000-000000000003', 'a1000000-0000-4000-8000-000000000004',
  'a1000000-0000-4000-8000-000000000005', 'a1000000-0000-4000-8000-000000000006',
  'a1000000-0000-4000-8000-000000000007');

-- Projects. Only 'local' is listed; 'other-org' must stay out of the response.
-- Each updated_at is distinct so the listing order does not depend on tie-breaking.
INSERT INTO factory_projects (
  id, org_id, created_by, name, description, default_model_id, model_scope, default_thinking_level,
  model_packs, default_model_pack_id, sandbox_working_directory, sandbox_settings,
  workspace_setup_command, active_template_id, active_template_heads, last_build_id,
  last_build_heads, last_build_inputs, last_build_attempted_at, last_push_build_at,
  build_start_uncertain, build_start_uncertain_since, build_on_push_enabled,
  build_push_debounce_minutes, self_review_enabled, auto_run_enabled,
  environment_backfilled_at, created_at, updated_at
) VALUES
  -- Legacy: only default_model_id, so the route synthesizes a single "default" pack.
  ('a1000000-0000-4000-8000-000000000001', 'local', 'local', 'Legacy default', 'Single column model',
   'anthropic/claude-x', 'hybrid', 'high',
   NULL, NULL, '/workspace/legacy', '{}',
   'make setup', NULL, NULL, NULL,
   '{"main":"abc123","dev":"def456"}', 'build-input-1', '2026-01-05 09:00:00.000999+00', '2026-01-05 09:30:00.123456+00',
   false, NULL, true, 15, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:00.007777+00', '2026-01-06 12:00:00.500001+00'),
  -- Model packs win over the stale column; default pack is "deep".
  ('a1000000-0000-4000-8000-000000000002', 'local', 'local', 'Model packs', NULL,
   'stale/column-model', 'user', 'low',
   '[{"id":"fast","name":"Fast","models":[{"modelId":"openai/gpt-x","thinkingLevel":"low"}]},{"id":"deep","name":"Deep","models":[{"modelId":"anthropic/claude-y","thinkingLevel":"max"},{"modelId":"other/z","thinkingLevel":"off"}]}]',
   'deep', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   NULL,
   false, NULL, false, 30, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:01+00', '2026-01-07 08:00:00+00'),
  -- An empty JSON array is truthy, so it wins over the legacy column.
  ('a1000000-0000-4000-8000-000000000003', 'local', 'local', 'Empty packs array', NULL,
   'anthropic/claude-x', 'factory', 'high',
   '[]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:02+00', '2026-01-03 00:00:00+00'),
  -- No model, invalid thinking level, unknown scope.
  ('a1000000-0000-4000-8000-000000000004', 'local', 'local', 'Bare', NULL,
   NULL, 'weird', 'bogus',
   NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:03+00', '2026-01-02 00:00:00+00'),
  -- Empty legacy id yields no pack.
  ('a1000000-0000-4000-8000-000000000005', 'local', 'local', 'Empty legacy id', NULL,
   '', 'hybrid', 'xhigh',
   NULL, NULL, NULL, '{"zeta":1,"alpha":{"nested":true,"b":2}}', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:04+00', '2026-01-04 00:00:00+00'),
  -- Default pack points at a pack whose model list is empty.
  ('a1000000-0000-4000-8000-000000000006', 'local', 'local', 'Empty first pack', NULL,
   NULL, 'factory', 'low',
   '[{"id":"alpha","name":"Alpha","models":[]}]', 'alpha', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:05+00', '2026-01-08 00:00:00+00'),
  -- Other organization: must not appear, and its links must not appear.
  ('a1000000-0000-4000-8000-000000000007', 'other-org', 'other-user', 'Other org project', NULL,
   'other/model', 'hybrid', 'medium',
   NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   '2026-01-01 00:00:00+00', '2026-01-01 00:00:06+00', '2026-01-09 00:00:00+00');

INSERT INTO queue_health_settings (id, org_id, factory_project_id, config, created_at, updated_at)
SELECT q.id::uuid, q.org_id, q.project_id, q.config::jsonb, '2026-01-01', '2026-01-01'
FROM (VALUES
  ('f1000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
    '{"thresholdsSeconds":[-1e-7,0,0.000001,120.0,1937657244322326.25,1e21]}'),
  ('f1000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000002',
    '{"thresholdsSeconds":[9007199254740992,9007199254740993]}'),
  ('f1000000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000003',
    '{"thresholdsSeconds":[]}'),
  ('f1000000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000004',
    '{"thresholdsSeconds":["5"]}'),
  ('f1000000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000005',
    '{"thresholdsSeconds":[1e400]}'),
  ('f1000000-0000-4000-8000-000000000006', 'other-org', 'a1000000-0000-4000-8000-000000000006',
    '{"thresholdsSeconds":[30]}'),
  ('f1000000-0000-4000-8000-000000000007', 'local', 'a1000000-0000-4000-8000-000000000007',
    '{"thresholdsSeconds":[90]}')
) AS q(id, org_id, project_id, config);

-- Installations: two GitHub installations for local, one GitLab, one Jira, one GitHub for other-org.
INSERT INTO source_control_installations (
  id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at
) VALUES
  ('b1000000-0000-4000-8000-000000000001', 'github', 'local', 'local', '1001', 'acme', 'Organization', '{}', '2026-01-01 00:00:00.100000+00'),
  ('b1000000-0000-4000-8000-000000000002', 'gitlab', 'local', 'local', '2001', 'acme-gl', 'Group', '{}', '2026-01-01 00:00:00.200000+00'),
  ('b1000000-0000-4000-8000-000000000003', 'github', 'other-org', 'other-user', '1002', 'other', 'Organization', '{}', '2026-01-01 00:00:00.300000+00'),
  ('b1000000-0000-4000-8000-000000000004', 'github', 'local', 'local', '1003', 'acme-two', 'Organization', '{}', '2026-01-01 00:00:00.400000+00'),
  ('b1000000-0000-4000-8000-000000000005', 'jira', 'local', 'local', '3001', 'acme-jira', 'Site', '{}', '2026-01-01 00:00:00.500000+00');

-- Repositories. The last one lives under the other-org installation.
INSERT INTO source_control_repositories (
  id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at
) VALUES
  ('c1000000-0000-4000-8000-000000000001', 'b1000000-0000-4000-8000-000000000001', '5001', 'acme/alpha', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('c1000000-0000-4000-8000-000000000002', 'b1000000-0000-4000-8000-000000000001', '5002', 'acme/beta', 'trunk', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('c1000000-0000-4000-8000-000000000003', 'b1000000-0000-4000-8000-000000000002', '6001', 'acme-gl/alpha', 'develop', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('c1000000-0000-4000-8000-000000000004', 'b1000000-0000-4000-8000-000000000004', '5004', 'acme/gamma', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('c1000000-0000-4000-8000-000000000005', 'b1000000-0000-4000-8000-000000000003', '5003', 'other/secret', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00');

-- Connections. Insert order differs from created_at order, so the listing must sort by created_at.
INSERT INTO factory_project_source_control_connections (
  id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at
) VALUES
  -- Local GitHub A, the newest; carries two links with identical created_at (id tie-break).
  ('d1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'github', 'b1000000-0000-4000-8000-000000000001', 'local', '2026-01-03 10:00:00.000100+00'),
  -- GitHub installation two, older than connection one.
  ('d1000000-0000-4000-8000-000000000002', 'a1000000-0000-4000-8000-000000000001', 'github', 'b1000000-0000-4000-8000-000000000004', 'local', '2026-01-02 10:00:00.000200+00'),
  -- GitLab, oldest.
  ('d1000000-0000-4000-8000-000000000003', 'a1000000-0000-4000-8000-000000000001', 'gitlab', 'b1000000-0000-4000-8000-000000000002', 'local', '2026-01-01 10:00:00.000300+00'),
  -- Installation belongs to other-org: dropped.
  ('d1000000-0000-4000-8000-000000000004', 'a1000000-0000-4000-8000-000000000001', 'github', 'b1000000-0000-4000-8000-000000000003', 'local', '2026-01-01 09:00:00+00'),
  -- Jira is not a version-control integration: never listed.
  ('d1000000-0000-4000-8000-000000000005', 'a1000000-0000-4000-8000-000000000001', 'jira', 'b1000000-0000-4000-8000-000000000005', 'local', '2026-01-01 08:00:00+00'),
  -- Model-packs project: one GitHub connection with one link to a GitLab-installation repository.
  ('d1000000-0000-4000-8000-000000000006', 'a1000000-0000-4000-8000-000000000002', 'github', 'b1000000-0000-4000-8000-000000000001', 'local', '2026-01-04 10:00:00+00'),
  -- Factory project: GitLab connection to a GitHub-installation repository (link fields null).
  ('d1000000-0000-4000-8000-000000000007', 'a1000000-0000-4000-8000-000000000003', 'gitlab', 'b1000000-0000-4000-8000-000000000002', 'local', '2026-01-05 10:00:00+00'),
  -- Other-org project's connection: never listed for local.
  ('d1000000-0000-4000-8000-000000000008', 'a1000000-0000-4000-8000-000000000007', 'github', 'b1000000-0000-4000-8000-000000000001', 'other-user', '2026-01-05 11:00:00+00'),
  -- Empty legacy project: a connection with no links.
  ('d1000000-0000-4000-8000-000000000009', 'a1000000-0000-4000-8000-000000000005', 'github', 'b1000000-0000-4000-8000-000000000001', 'local', '2026-01-06 10:00:00+00');

-- Links. Several rows share a connection; one points at a repository that does not exist.
INSERT INTO factory_project_repositories (
  id, connection_id, repository_id, branch, setup_command, teardown_command, position, in_environment,
  last_build_status, last_build_error, created_at, updated_at
) VALUES
  -- Two links with identical created_at: id order decides.
  ('e1000000-0000-4000-8000-000000000002', 'd1000000-0000-4000-8000-000000000001', 'c1000000-0000-4000-8000-000000000002', NULL, NULL, NULL, 2, true, 'failed', 'Synthetic build failure', '2026-01-03 10:00:01.000500+00', '2026-01-03 10:00:01+00'),
  ('e1000000-0000-4000-8000-000000000001', 'd1000000-0000-4000-8000-000000000001', 'c1000000-0000-4000-8000-000000000001', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-01-03 10:00:01.000500+00', '2026-01-03 10:00:01+00'),
  -- Link to the other-org repository: fields null.
  ('e1000000-0000-4000-8000-000000000003', 'd1000000-0000-4000-8000-000000000001', 'c1000000-0000-4000-8000-000000000005', 'x', NULL, NULL, 3, false, 'unbuilt', NULL, '2026-01-03 10:00:02+00', '2026-01-03 10:00:02+00'),
  ('e1000000-0000-4000-8000-000000000004', 'd1000000-0000-4000-8000-000000000002', 'c1000000-0000-4000-8000-000000000004', 'feature/x', NULL, NULL, 1, true, 'unbuilt', NULL, '2026-01-02 10:00:03+00', '2026-01-02 10:00:03+00'),
  ('e1000000-0000-4000-8000-000000000005', 'd1000000-0000-4000-8000-000000000003', 'c1000000-0000-4000-8000-000000000003', 'develop', NULL, NULL, 1, true, 'unbuilt', NULL, '2026-01-01 10:00:04+00', '2026-01-01 10:00:04+00'),
  -- GitLab connection linking a GitHub-installation repository: fields null.
  ('e1000000-0000-4000-8000-000000000006', 'd1000000-0000-4000-8000-000000000003', 'c1000000-0000-4000-8000-000000000001', NULL, NULL, NULL, 2, false, 'unbuilt', NULL, '2026-01-01 10:00:05+00', '2026-01-01 10:00:05+00'),
  ('e1000000-0000-4000-8000-000000000007', 'd1000000-0000-4000-8000-000000000006', 'c1000000-0000-4000-8000-000000000003', 'main', NULL, NULL, 1, true, 'unbuilt', NULL, '2026-01-04 10:00:06+00', '2026-01-04 10:00:06+00'),
  -- Missing repository row: fields null.
  ('e1000000-0000-4000-8000-000000000008', 'd1000000-0000-4000-8000-000000000006', 'c1000000-0000-4000-8000-0000000000ff', NULL, NULL, NULL, 2, false, 'unbuilt', NULL, '2026-01-04 10:00:07+00', '2026-01-04 10:00:07+00'),
  ('e1000000-0000-4000-8000-000000000009', 'd1000000-0000-4000-8000-000000000007', 'c1000000-0000-4000-8000-000000000001', 'main', NULL, NULL, 1, true, 'unbuilt', NULL, '2026-01-05 10:00:08+00', '2026-01-05 10:00:08+00');

-- Populated overview with completed, reopened, canceled, and not-run cards.
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES
  ('71000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001', 'Completed manual card', '2026-01-02T00:00:00Z', '2026-01-02T07:00:00Z'),
  ('71000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001', 'Reopened issue card', '2026-01-02T12:00:00Z', '2026-01-03T09:00:00Z'),
  ('71000000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000001', 'Canceled manual card', '2026-01-03T00:00:00Z', '2026-01-03T01:00:00Z'),
  ('71000000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000001', 'Ignored unrun card', '2026-01-01T00:00:00Z', '2026-01-01T01:00:00Z');

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, created_by, created_at, updated_at)
VALUES
  ('72000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000001', 'work', '["done"]',
   '[{"stage":"intake","enteredAt":"2026-01-02T00:00:00Z","exitedAt":"2026-01-02T06:00:00Z","by":"local","exitedBy":"local"},
     {"stage":"planning","enteredAt":"2026-01-02T06:00:00Z","exitedAt":"2026-01-02T07:00:00Z","by":"local","exitedBy":"agent:parity"},
     {"stage":"done","enteredAt":"2026-01-02T07:00:00Z","by":"agent:parity"}]',
   '{"planning":"parity-session-a"}', 'local', '2026-01-02T00:00:00Z', '2026-01-02T07:00:00Z'),
  ('72000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000002', 'work', '["planning"]',
   '[{"stage":"planning","enteredAt":"2026-01-02T12:00:00Z","exitedAt":"2026-01-02T13:00:00Z","by":"local","exitedBy":"agent:parity"},
     {"stage":"done","enteredAt":"2026-01-02T13:00:00Z","exitedAt":"2026-01-03T09:00:00Z","by":"agent:parity","exitedBy":"local"},
     {"stage":"planning","enteredAt":"2026-01-03T09:00:00Z","by":"local"}]',
   '{"planning":"parity-session-b"}', 'local', '2026-01-02T12:00:00Z', '2026-01-03T09:00:00Z'),
  ('72000000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000003', 'work', '["canceled"]',
   '[{"stage":"execute","enteredAt":"2026-01-03T00:00:00Z","exitedAt":"2026-01-03T01:00:00Z","by":"local","exitedBy":"factory-tool-result-rule"},
     {"stage":"canceled","enteredAt":"2026-01-03T01:00:00Z","by":"factory-tool-result-rule"}]',
   '{"execute":"parity-session-c"}', 'local', '2026-01-03T00:00:00Z', '2026-01-03T01:00:00Z'),
  ('72000000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000004', NULL, '["execute"]',
   '[{"stage":"execute","enteredAt":"ignored-without-session","by":"local"}]',
   '{}', 'local', '2026-01-01T00:00:00Z', '2026-01-01T01:00:00Z');

INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
  provider, integration_id, source_type, external_id, labels, role, created_at, updated_at)
VALUES
  ('73000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000002', 'gitlab', 'parity-gitlab', 'issue', 'parity-1',
   '[]', 'attached', '2026-01-02T12:00:00Z', '2026-01-02T12:00:00Z'),
  ('73000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000002', 'github', 'parity-github', 'issue', 'parity-2',
   '[]', 'origin', '2026-01-02T12:01:00Z', '2026-01-02T12:01:00Z');

-- Same source in two factories, in the same millisecond; project ID breaks the tie.
INSERT INTO intake_source_subscriptions
  (id, org_id, integration_id, source_id, factory_project_id, labels, created_at, updated_at)
VALUES
  ('74000000-0000-4000-8000-000000000002', 'local', 'github', 'fixture-shared',
   'a1000000-0000-4000-8000-000000000002', '[" Backend ","P1"]',
   '2026-01-01T00:00:00.000100Z', '2026-01-01T00:00:00.000100Z'),
  ('74000000-0000-4000-8000-000000000001', 'local', 'github', 'fixture-shared',
   'a1000000-0000-4000-8000-000000000001', NULL,
   '2026-01-01T00:00:00.000900Z', '2026-01-01T00:00:00.000900Z'),
  ('74000000-0000-4000-8000-000000000003', 'local', 'gitlab', 'fixture-other-source',
   'a1000000-0000-4000-8000-000000000001', '[]',
   '2026-01-01T00:00:01.123Z', '2026-01-01T00:00:01.123Z'),
  ('74000000-0000-4000-8000-000000000004', 'other-org', 'github', 'never-visible',
   'a1000000-0000-4000-8000-000000000007', NULL,
   '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z');

INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at)
VALUES
  ('75000000-0000-4000-8000-000000000001', 'local',
   '{"github":{"sourceIds":["fixture-shared","retained-choice"],"enabled":true},"gitlab":null,"unregistered":{"enabled":true,"sourceIds":["never-visible"]}}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('75000000-0000-4000-8000-000000000002', 'other-org',
   '{"gitlab":{"enabled":true,"sourceIds":["never-visible"]}}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (org_id) DO UPDATE SET config = EXCLUDED.config, updated_at = EXCLUDED.updated_at;

COMMIT;
"#;
