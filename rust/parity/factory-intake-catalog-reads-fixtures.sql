-- Synthetic GitHub installations, repositories, and intake settings for the intake catalog reads.
BEGIN;
DELETE FROM source_control_repositories WHERE id::text LIKE 'd9200000-%';
DELETE FROM source_control_installations WHERE id::text LIKE 'd9100000-%';
DELETE FROM intake_org_settings WHERE org_id = 'local';

INSERT INTO source_control_installations (
  id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at
) VALUES
  ('d9100000-0000-4000-8000-000000000001', 'github', 'local', 'local', '9001', 'acme', 'Organization', '{}', '2026-01-01 00:00:00+00'),
  ('d9100000-0000-4000-8000-000000000002', 'github', 'local', 'local', '9002', 'beta-labs', 'Organization', '{}', '2026-01-01 00:00:00+00'),
  ('d9100000-0000-4000-8000-000000000003', 'github', 'local', 'local', '9003', 'empty-org', 'Organization', '{}', '2026-01-01 00:00:00+00'),
  ('d9100000-0000-4000-8000-000000000004', 'github', 'other-org', 'other-org', '9004', 'foreign', 'Organization', '{}', '2026-01-01 00:00:00+00'),
  ('d9100000-0000-4000-8000-000000000005', 'gitlab', 'local', 'local', '9005', 'gl-group', 'Group', '{}', '2026-01-01 00:00:00+00');

INSERT INTO source_control_repositories (
  id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at
) VALUES
  ('d9200000-0000-4000-8000-000000000001', 'd9100000-0000-4000-8000-000000000001', '5101', 'acme/one', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('d9200000-0000-4000-8000-000000000002', 'd9100000-0000-4000-8000-000000000001', '5102', 'acme/two', 'release', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('d9200000-0000-4000-8000-000000000003', 'd9100000-0000-4000-8000-000000000002', '5103', 'beta-labs/tool', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('d9200000-0000-4000-8000-000000000004', 'd9100000-0000-4000-8000-000000000004', '5104', 'foreign/hidden', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('d9200000-0000-4000-8000-000000000005', 'd9100000-0000-4000-8000-000000000005', '5105', 'gitlab/only', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00');
COMMIT;
