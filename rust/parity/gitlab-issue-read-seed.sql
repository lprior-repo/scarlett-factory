-- Synthetic GitLab issue-read rows (port 43973). Applied to the original recording DB and to the candidate replay DB.
BEGIN;
DELETE FROM intake_source_subscriptions WHERE id = 'ea200000-0000-4000-8000-000000000001';
DELETE FROM factory_projects WHERE id IN ('ea100000-0000-4000-8000-000000000001', 'ea100000-0000-4000-8000-000000000002');
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('ea100000-0000-4000-8000-000000000001', 'local', 'local', 'Synthetic GitLab read fixture', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
       ('ea100000-0000-4000-8000-000000000002', 'local', 'local', 'Synthetic GitLab unbound fixture', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at)
VALUES ('ea300000-0000-4000-8000-000000000001', 'local', jsonb_build_object('gitlab', jsonb_build_object('enabled', true, 'sourceIds', jsonb_build_array('gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIn0'::text))),
        '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (org_id) DO UPDATE SET config = jsonb_set(COALESCE(intake_org_settings.config, '{}'::jsonb),
  '{gitlab}', EXCLUDED.config->'gitlab', true), updated_at = EXCLUDED.updated_at;
INSERT INTO intake_source_subscriptions
  (id, org_id, integration_id, source_id, factory_project_id, labels, created_at, updated_at)
VALUES ('ea200000-0000-4000-8000-000000000001', 'local', 'gitlab', 'gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQzOTczIiwicHJvamVjdElkIjoiNzQwIn0', 'ea100000-0000-4000-8000-000000000001', '[]', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
COMMIT;
