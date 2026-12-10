#!/usr/bin/env bash
set -euo pipefail
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" <<'SQL'
DO $$
BEGIN
  IF to_regclass('source_control_installations') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END
$$;
DELETE FROM factory_project_source_control_connections;
DELETE FROM factory_project_repositories;
DELETE FROM source_control_repositories;
DELETE FROM source_control_installations;
DELETE FROM intake_org_settings WHERE org_id <> 'local';
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES
  ('f1000000-0000-4000-8000-000000000001', 'local', 'local', 'Intake read alpha', '2026-01-01', '2026-01-01'),
  ('f1000000-0000-4000-8000-000000000002', 'local', 'local', 'Intake read beta', '2026-01-01', '2026-01-01')
ON CONFLICT (id) DO NOTHING;
INSERT INTO source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at) VALUES
  ('f2000000-0000-4000-8000-000000000001', 'github', 'local', 'local', '2001', 'acme', 'Organization', '{}', '2026-01-01 00:00:00+00'),
  ('f2000000-0000-4000-8000-000000000002', 'github', 'local', 'local', '2002', 'octo-org', 'Organization', '{}', '2026-01-02 00:00:00+00'),
  ('f2000000-0000-4000-8000-000000000003', 'github', 'local', 'local', 'not-a-number', 'broken', 'Organization', '{}', '2026-01-03 00:00:00+00'),
  ('f2000000-0000-4000-8000-000000000004', 'github', 'other-org', 'other-user', '9999', 'foreign', 'Organization', '{}', '2026-01-04 00:00:00+00'),
  ('f2000000-0000-4000-8000-000000000005', 'gitlab', 'local', 'local', 'direct', 'gitlab-local', 'GitLab', '{"host":"gitlab.test"}', '2026-01-05 00:00:00+00')
ON CONFLICT (id) DO NOTHING;
INSERT INTO source_control_repositories (id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at) VALUES
  ('f3000000-0000-4000-8000-000000000001', 'f2000000-0000-4000-8000-000000000001', '5001', 'acme/alpha', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f3000000-0000-4000-8000-000000000002', 'f2000000-0000-4000-8000-000000000001', '5002', 'acme/beta', 'develop', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f3000000-0000-4000-8000-000000000003', 'f2000000-0000-4000-8000-000000000002', '6001', 'octo-org/gamma', 'main', '{}', '2026-01-02 00:00:00+00', '2026-01-02 00:00:00+00'),
  ('f3000000-0000-4000-8000-000000000004', 'f2000000-0000-4000-8000-000000000003', '7001', 'broken/delta', 'main', '{}', '2026-01-03 00:00:00+00', '2026-01-03 00:00:00+00'),
  ('f3000000-0000-4000-8000-000000000005', 'f2000000-0000-4000-8000-000000000004', '8001', 'foreign/epsilon', 'main', '{}', '2026-01-04 00:00:00+00', '2026-01-04 00:00:00+00'),
  ('f3000000-0000-4000-8000-000000000006', 'f2000000-0000-4000-8000-000000000005', 'gitlab:9901', 'gitlab-local/zeta', 'main', '{}', '2026-01-05 00:00:00+00', '2026-01-05 00:00:00+00'),
  ('f3000000-0000-4000-8000-000000000007', 'f2000000-0000-4000-8000-000000000001', '5009', 'acme/forbidden', 'main', '{}', '2026-01-06 00:00:00+00', '2026-01-06 00:00:00+00'),
  ('f3000000-0000-4000-8000-000000000008', 'f2000000-0000-4000-8000-000000000002', '5010', 'acme/missing', 'main', '{}', '2026-01-07 00:00:00+00', '2026-01-07 00:00:00+00')
ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) VALUES
  ('f4000000-0000-4000-8000-000000000001', 'f1000000-0000-4000-8000-000000000001', 'github', 'f2000000-0000-4000-8000-000000000001', 'local', '2026-01-01 00:00:00+00'),
  ('f4000000-0000-4000-8000-000000000002', 'f1000000-0000-4000-8000-000000000002', 'github', 'f2000000-0000-4000-8000-000000000001', 'local', '2026-01-01 00:00:00+00')
ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_project_repositories (id, connection_id, repository_id, branch, setup_command, teardown_command, position, in_environment, last_build_status, last_build_error, created_at, updated_at) VALUES
  ('f5000000-0000-4000-8000-000000000001', 'f4000000-0000-4000-8000-000000000001', 'f3000000-0000-4000-8000-000000000001', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f5000000-0000-4000-8000-000000000002', 'f4000000-0000-4000-8000-000000000002', 'f3000000-0000-4000-8000-000000000002', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00')
ON CONFLICT (id) DO NOTHING;
INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at) VALUES
  ('f6000000-0000-4000-8000-000000000001', 'local', '{"github":{"enabled":true,"sourceIds":["f3000000-0000-4000-8000-000000000001","f3000000-0000-4000-8000-000000000002","f3000000-0000-4000-8000-000000000003","f3000000-0000-4000-8000-000000000005","f3000000-0000-4000-8000-000000000006","f3000000-0000-4000-8000-000000000009"]}}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00')
ON CONFLICT (org_id) DO UPDATE SET config = EXCLUDED.config;
SQL
