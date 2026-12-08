-- Synthetic GitLab issue-read rows (port 43973). Applied to the original recording DB and to the candidate replay DB.
-- Non-destructive and idempotent: fixed-ID rows are inserted with ON CONFLICT DO NOTHING and then asserted to hold exactly
-- the expected fixture content; a pre-existing row with different content fails the transaction and is left intact.
-- The org settings row (keyed by org_id) is merged, not replaced: only the "gitlab" key is set; other keys are preserved.
BEGIN;
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('ea100000-0000-4000-8000-000000000001', 'local', 'local', 'Synthetic GitLab read fixture', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
       ('ea100000-0000-4000-8000-000000000002', 'local', 'local', 'Synthetic GitLab unbound fixture', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;
INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at)
VALUES ('ea300000-0000-4000-8000-000000000001', 'local', jsonb_build_object('gitlab', jsonb_build_object('enabled', true, 'sourceIds', jsonb_build_array('gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIn0'::text))),
        '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (org_id) DO UPDATE SET config = jsonb_set(COALESCE(intake_org_settings.config, '{}'::jsonb),
  '{gitlab}', EXCLUDED.config->'gitlab', true), updated_at = EXCLUDED.updated_at;
INSERT INTO intake_source_subscriptions
  (id, org_id, integration_id, source_id, factory_project_id, labels, created_at, updated_at)
VALUES ('ea200000-0000-4000-8000-000000000001', 'local', 'gitlab', 'gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIn0', 'ea100000-0000-4000-8000-000000000001',
 '[]', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;
DO $$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM factory_projects WHERE id = 'ea100000-0000-4000-8000-000000000001'
      AND org_id = 'local' AND created_by = 'local' AND name = 'Synthetic GitLab read fixture') THEN
    RAISE EXCEPTION 'synthetic project ea100000...001 exists with different content; refusing to overwrite';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM factory_projects WHERE id = 'ea100000-0000-4000-8000-000000000002'
      AND org_id = 'local' AND created_by = 'local' AND name = 'Synthetic GitLab unbound fixture') THEN
    RAISE EXCEPTION 'synthetic project ea100000...002 exists with different content; refusing to overwrite';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM intake_source_subscriptions WHERE id = 'ea200000-0000-4000-8000-000000000001'
      AND org_id = 'local' AND integration_id = 'gitlab'
      AND source_id = 'gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIn0'
      AND factory_project_id = 'ea100000-0000-4000-8000-000000000001' AND labels = '[]'::jsonb) THEN
    RAISE EXCEPTION 'synthetic subscription ea200000...001 exists with different content; refusing to overwrite';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM intake_org_settings WHERE org_id = 'local'
      AND config->'gitlab' = jsonb_build_object('enabled', true, 'sourceIds', jsonb_build_array('gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIn0'::text))) THEN
    RAISE EXCEPTION 'org local intake settings gitlab config differs from synthetic fixture; refusing to overwrite';
  END IF;
END $$;
COMMIT;
