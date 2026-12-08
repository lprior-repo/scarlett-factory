-- Synthetic GitLab merge-request read rows. Applied to the original recording DB and to the candidate replay DB.
-- Non-destructive and idempotent: inserts with ON CONFLICT DO NOTHING, then asserts every fixed-ID row holds exactly the
-- expected fixture content. A pre-existing row with different content (e.g. another tenant) fails the transaction and is left intact.
DO $$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000001' AND org_id = 'local') THEN
    RAISE EXCEPTION 'missing synthetic base project; initialize disposable DB with project-storage-fixtures.sql first';
  END IF;
END $$;
BEGIN;
INSERT INTO source_control_installations (
  id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at
) VALUES (
  'b2000000-0000-4000-8000-000000000042', 'gitlab', 'local', 'local', 'synthetic-6001',
  'Synthetic GitLab', 'Group', '{"host":"127.0.0.1:43935","connection":{"type":"oauth","accessToken":"gitlab-direct-access-token"}}',
  '2026-12-05T00:00:00Z'
) ON CONFLICT (id) DO NOTHING;
INSERT INTO source_control_repositories (
  id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at
) VALUES (
  'c2000000-0000-4000-8000-000000000042', 'b2000000-0000-4000-8000-000000000042',
  '6001', 'synthetic/merge-request-read', 'main', '{}', '2026-12-05T00:00:00Z', '2026-12-05T00:00:00Z'
) ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_project_source_control_connections (
  id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at
) VALUES (
  'd2000000-0000-4000-8000-000000000042', 'a1000000-0000-4000-8000-000000000001',
  'gitlab', 'b2000000-0000-4000-8000-000000000042', 'local', '2026-12-05T00:00:00Z'
) ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_project_repositories (
  id, connection_id, repository_id, branch, position, in_environment, last_build_status, created_at, updated_at
) VALUES (
  'e2000000-0000-4000-8000-000000000042', 'd2000000-0000-4000-8000-000000000042',
  'c2000000-0000-4000-8000-000000000042', 'main', 1, true, 'unbuilt', '2026-12-05T00:00:00Z', '2026-12-05T00:00:00Z'
) ON CONFLICT (id) DO NOTHING;
DO $$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM source_control_installations WHERE id = 'b2000000-0000-4000-8000-000000000042'
      AND integration_id = 'gitlab' AND org_id = 'local' AND connected_by_user_id = 'local' AND external_id = 'synthetic-6001'
      AND account_name = 'Synthetic GitLab' AND account_type = 'Group'
      AND provider_metadata = '{"host":"127.0.0.1:43935","connection":{"type":"oauth","accessToken":"gitlab-direct-access-token"}}'::jsonb) THEN
    RAISE EXCEPTION 'synthetic installation b2000000...042 exists with different content; refusing to overwrite';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM source_control_repositories WHERE id = 'c2000000-0000-4000-8000-000000000042'
      AND installation_id = 'b2000000-0000-4000-8000-000000000042' AND external_id = '6001'
      AND slug = 'synthetic/merge-request-read' AND default_branch = 'main' AND provider_metadata = '{}'::jsonb) THEN
    RAISE EXCEPTION 'synthetic repository c2000000...042 exists with different content; refusing to overwrite';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM factory_project_source_control_connections WHERE id = 'd2000000-0000-4000-8000-000000000042'
      AND factory_project_id = 'a1000000-0000-4000-8000-000000000001' AND integration_id = 'gitlab'
      AND installation_id = 'b2000000-0000-4000-8000-000000000042' AND created_by_user_id = 'local') THEN
    RAISE EXCEPTION 'synthetic connection d2000000...042 exists with different content; refusing to overwrite';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM factory_project_repositories WHERE id = 'e2000000-0000-4000-8000-000000000042'
      AND connection_id = 'd2000000-0000-4000-8000-000000000042' AND repository_id = 'c2000000-0000-4000-8000-000000000042'
      AND branch = 'main' AND position = 1 AND in_environment AND last_build_status = 'unbuilt') THEN
    RAISE EXCEPTION 'synthetic project repository e2000000...042 exists with different content; refusing to overwrite';
  END IF;
END $$;
COMMIT;
