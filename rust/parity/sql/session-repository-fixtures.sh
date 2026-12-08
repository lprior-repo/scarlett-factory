# Verbatim SQL from session-repository-fixtures.sql. Usage: . sql/session-repository-fixtures.sh; session_repository_fixtures_sql | psql ...
session_repository_fixtures_sql() {
  sed "s|\${SCARLETT_PARITY_DB:-scarlett_rust_parity}|${SCARLETT_PARITY_DB:-scarlett_rust_parity}|g" <<'SQL'
-- Disposable source-control fixtures for GET work-items/:id/session-repository.
-- Load after project-storage-fixtures.sql in the guarded parity lab only.
-- IDs and provider data are synthetic; repository rows intentionally never call a provider API.
BEGIN;

DO $$
BEGIN
  IF current_database() <> '${SCARLETT_PARITY_DB:-scarlett_rust_parity}'
     OR NOT EXISTS (SELECT 1 FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000001') THEN
    RAISE EXCEPTION 'load only after project-storage-fixtures.sql in ${SCARLETT_PARITY_DB:-scarlett_rust_parity}';
  END IF;
END $$;

DELETE FROM factory_work_item_sources WHERE id BETWEEN '73300000-0000-4000-8000-000000000001' AND '73300000-0000-4000-8000-000000000011';
DELETE FROM factory_board_items WHERE id BETWEEN '72300000-0000-4000-8000-000000000001' AND '72300000-0000-4000-8000-000000000011';
DELETE FROM factory_work_items WHERE id BETWEEN '71300000-0000-4000-8000-000000000001' AND '71300000-0000-4000-8000-000000000011';
DELETE FROM factory_project_repositories WHERE id BETWEEN 'e1300000-0000-4000-8000-000000000001' AND 'e1300000-0000-4000-8000-000000000009';
DELETE FROM factory_project_source_control_connections WHERE id BETWEEN 'd1300000-0000-4000-8000-000000000001' AND 'd1300000-0000-4000-8000-000000000004';
DELETE FROM source_control_repositories WHERE id BETWEEN 'c1300000-0000-4000-8000-000000000001' AND 'c1300000-0000-4000-8000-000000000008';
DELETE FROM source_control_installations WHERE id IN ('b1300000-0000-4000-8000-000000000001','b1300000-0000-4000-8000-000000000002');
DELETE FROM factory_projects WHERE id BETWEEN 'a1000000-0000-4000-8000-000000000031' AND 'a1000000-0000-4000-8000-000000000033';

INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
VALUES
  ('a1000000-0000-4000-8000-000000000031', 'local', 'local', 'Session repository fixtures',
   '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z'),
  ('a1000000-0000-4000-8000-000000000032', 'local', 'local', 'Session repository no-link fixture',
   '2026-04-01T00:00:00Z', '2026-04-01T00:00:01Z', '2026-04-01T00:00:01Z'),
  ('a1000000-0000-4000-8000-000000000033', 'local', 'local', 'Session repository no-environment fixture',
   '2026-04-01T00:00:00Z', '2026-04-01T00:00:02Z', '2026-04-01T00:00:02Z');

INSERT INTO source_control_installations (
  id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at
) VALUES
  ('b1300000-0000-4000-8000-000000000001', 'github', 'local', 'local', '1301', 'parity-github', 'Organization', '{}', '2026-04-01T00:00:00Z'),
  ('b1300000-0000-4000-8000-000000000002', 'gitlab', 'local', 'local', '1302', 'parity-gitlab', 'Group', '{}', '2026-04-01T00:00:01Z');

INSERT INTO source_control_repositories (
  id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at
) VALUES
  ('c1300000-0000-4000-8000-000000000001', 'b1300000-0000-4000-8000-000000000001', '9001', 'parity/alpha', 'main', '{}', '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z'),
  ('c1300000-0000-4000-8000-000000000002', 'b1300000-0000-4000-8000-000000000001', '9002', 'parity/beta', 'main', '{}', '2026-04-01T00:00:01Z', '2026-04-01T00:00:01Z'),
  ('c1300000-0000-4000-8000-000000000003', 'b1300000-0000-4000-8000-000000000001', '9003', 'parity/shared', 'main', '{}', '2026-04-01T00:00:02Z', '2026-04-01T00:00:02Z'),
  ('c1300000-0000-4000-8000-000000000004', 'b1300000-0000-4000-8000-000000000001', '9004', 'parity/shared', 'main', '{}', '2026-04-01T00:00:03Z', '2026-04-01T00:00:03Z'),
  ('c1300000-0000-4000-8000-000000000005', 'b1300000-0000-4000-8000-000000000001', '9005', 'parity/no-env-alpha', 'main', '{}', '2026-04-01T00:00:04Z', '2026-04-01T00:00:04Z'),
  ('c1300000-0000-4000-8000-000000000006', 'b1300000-0000-4000-8000-000000000001', '9006', 'parity/no-env-beta', 'main', '{}', '2026-04-01T00:00:05Z', '2026-04-01T00:00:05Z'),
  ('c1300000-0000-4000-8000-000000000007', 'b1300000-0000-4000-8000-000000000002', '9101', 'parity/gitlab', 'main', '{}', '2026-04-01T00:00:06Z', '2026-04-01T00:00:06Z'),
  ('c1300000-0000-4000-8000-000000000008', 'b1300000-0000-4000-8000-000000000002', '9102', 'parity/gitlab-default', 'main', '{}', '2026-04-01T00:00:07Z', '2026-04-01T00:00:07Z');

INSERT INTO factory_project_source_control_connections (
  id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at
) VALUES
  ('d1300000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000031', 'github', 'b1300000-0000-4000-8000-000000000001', 'local', '2026-04-01T01:00:00Z'),
  ('d1300000-0000-4000-8000-000000000002', 'a1000000-0000-4000-8000-000000000031', 'gitlab', 'b1300000-0000-4000-8000-000000000002', 'local', '2026-04-01T01:00:01Z'),
  ('d1300000-0000-4000-8000-000000000003', 'a1000000-0000-4000-8000-000000000033', 'github', 'b1300000-0000-4000-8000-000000000001', 'local', '2026-04-01T01:00:02Z'),
  ('d1300000-0000-4000-8000-000000000004', 'a1000000-0000-4000-8000-000000000032', 'gitlab', 'b1300000-0000-4000-8000-000000000002', 'local', '2026-04-01T01:00:03Z');

INSERT INTO factory_project_repositories (
  id, connection_id, repository_id, branch, setup_command, teardown_command, position, in_environment,
  last_build_status, last_build_error, created_at, updated_at
) VALUES
  ('e1300000-0000-4000-8000-000000000001', 'd1300000-0000-4000-8000-000000000001', 'c1300000-0000-4000-8000-000000000001', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-04-01T01:00:00Z', '2026-04-01T01:00:00Z'),
  ('e1300000-0000-4000-8000-000000000002', 'd1300000-0000-4000-8000-000000000001', 'c1300000-0000-4000-8000-000000000002', 'main', NULL, NULL, 2, true, 'configured', NULL, '2026-04-01T01:00:01Z', '2026-04-01T01:00:01Z'),
  -- For duplicate slugs, the environment link at position 2 must win over position 1.
  ('e1300000-0000-4000-8000-000000000003', 'd1300000-0000-4000-8000-000000000001', 'c1300000-0000-4000-8000-000000000003', 'main', NULL, NULL, 1, false, 'unbuilt', NULL, '2026-04-01T01:00:02Z', '2026-04-01T01:00:02Z'),
  ('e1300000-0000-4000-8000-000000000004', 'd1300000-0000-4000-8000-000000000001', 'c1300000-0000-4000-8000-000000000004', 'main', NULL, NULL, 2, true, 'configured', NULL, '2026-04-01T01:00:03Z', '2026-04-01T01:00:03Z'),
  ('e1300000-0000-4000-8000-000000000005', 'd1300000-0000-4000-8000-000000000003', 'c1300000-0000-4000-8000-000000000005', 'main', NULL, NULL, 1, false, 'unbuilt', NULL, '2026-04-01T01:00:04Z', '2026-04-01T01:00:04Z'),
  ('e1300000-0000-4000-8000-000000000006', 'd1300000-0000-4000-8000-000000000003', 'c1300000-0000-4000-8000-000000000006', 'main', NULL, NULL, 2, false, 'unbuilt', NULL, '2026-04-01T01:00:05Z', '2026-04-01T01:00:05Z'),
  ('e1300000-0000-4000-8000-000000000007', 'd1300000-0000-4000-8000-000000000002', 'c1300000-0000-4000-8000-000000000007', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-04-01T01:00:06Z', '2026-04-01T01:00:06Z'),
  ('e1300000-0000-4000-8000-000000000008', 'd1300000-0000-4000-8000-000000000004', 'c1300000-0000-4000-8000-000000000007', 'main', NULL, NULL, 2, true, 'configured', NULL, '2026-04-01T01:00:07Z', '2026-04-01T01:00:07Z'),
  ('e1300000-0000-4000-8000-000000000009', 'd1300000-0000-4000-8000-000000000004', 'c1300000-0000-4000-8000-000000000008', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-04-01T01:00:08Z', '2026-04-01T01:00:08Z');
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('71300000-0000-4000-8000-000000000010', 'local', 'a1000000-0000-4000-8000-000000000032',
        'Configured integration but no project connection', '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z'),
       ('71300000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000033',
        'Repositories outside the environment', '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z');

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('71300000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       'local', 'a1000000-0000-4000-8000-000000000031', title,
       '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z'
FROM (VALUES
  (1, 'External repository id precedence'), (2, 'Explicit slug'), (3, 'Stale id URL hint'),
  (4, 'Other provider hint'), (5, 'No explicit repository'), (6, 'Environment duplicate slug'),
  (7, 'Linear mapped repository'), (8, 'Explicit repository beats Linear map'), (9, 'No integration')
) AS items(n, title);

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, metadata, created_by, created_at, updated_at)
SELECT ('72300000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       'local', 'a1000000-0000-4000-8000-000000000031',
       '71300000-0000-4000-8000-' || lpad(n::text, 12, '0'), 'work', '["intake"]', '[]', '{}', metadata::jsonb,
       'local', '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z'
FROM (VALUES
  (1, '{"repository":"parity/beta"}'),
  (2, '{"repository":"parity/beta"}'),
  (3, '{}'), (4, '{}'), (5, '{}'), (6, '{"repository":"parity/shared"}'),
  (7, '{}'), (8, '{"repository":"parity/alpha"}'), (9, '{}')
) AS cards(n, metadata);

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, metadata, created_by, created_at, updated_at)
VALUES ('72300000-0000-4000-8000-000000000010', 'local', 'a1000000-0000-4000-8000-000000000032',
  '71300000-0000-4000-8000-000000000010', 'work', '["intake"]', '[]', '{}', '{}', 'local',
  '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z'),
       ('72300000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000033',
  '71300000-0000-4000-8000-000000000011', 'work', '["intake"]', '[]', '{}', '{}', 'local',
  '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z');

INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
  provider, integration_id, source_type, external_id, url, labels, role, metadata, created_at, updated_at)
SELECT ('73300000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       'local', 'a1000000-0000-4000-8000-000000000031',
       '71300000-0000-4000-8000-' || lpad(n::text, 12, '0'), provider, integration, kind,
       'session-repository-fixture-' || n, url, '[]', 'origin', metadata::jsonb,
       '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z'
FROM (VALUES
  (1, 'github', 'github', 'issue', 'https://github.com/parity/alpha/issues/1', '{"githubRepositoryId":9001}'),
  (2, 'github', 'github', 'issue', 'https://github.com/parity/beta/issues/2', '{"repository":"parity/alpha"}'),
  (3, 'github', 'github', 'issue', 'https://github.com/parity/stale/issues/3', '{"githubRepositoryId":"9999"}'),
  (4, 'gitlab', 'gitlab', 'issue', 'https://gitlab.com/parity/gitlab/-/issues/4', '{"gitlabProjectId":"9101"}'),
  (6, 'github', 'github', 'issue', 'https://github.com/parity/shared/issues/6', '{}'),
  (7, 'github', 'github', 'issue', 'https://github.com/parity/alpha/issues/7', '{"linearProjectId":"linear-project-1"}'),
  (8, 'github', 'github', 'issue', 'https://github.com/parity/alpha/issues/8', '{"linearProjectId":"linear-project-1"}'),
  (9, 'github', 'github', 'issue', 'https://github.com/parity/alpha/issues/9', '{}')
) AS sources(n, provider, integration, kind, url, metadata);

INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
  provider, integration_id, source_type, external_id, url, labels, role, metadata, created_at, updated_at)
VALUES ('73300000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000031',
        '71300000-0000-4000-8000-000000000005', 'github', 'github', 'issue', 'session-repository-fixture-5',
        'https://github.com/parity/alpha/issues/5', '[]', 'origin', '{}', '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z'),
       ('73300000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000031',
        '71300000-0000-4000-8000-000000000001', 'github', 'github', 'pull-request', 'session-repository-fixture-11',
        'https://github.com/parity/beta/pull/11', '[]', 'attached', '{"githubRepositoryId":9002}', '2026-03-31T23:59:00Z', '2026-03-31T23:59:00Z'),
       ('73300000-0000-4000-8000-000000000010', 'local', 'a1000000-0000-4000-8000-000000000032',
        '71300000-0000-4000-8000-000000000010', 'gitlab', 'gitlab', 'issue', 'session-repository-fixture-10',
        'https://gitlab.com/parity/gitlab/-/issues/10', '[]', 'origin', '{"gitlabProjectId":9101}', '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z');

INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at)
VALUES ('75000000-0000-4000-8000-000000000031', 'local',
  '{"linear":{"repositoryByLinearProject":{"linear-project-1":"parity/beta"}}}',
  '2026-04-01T00:00:00Z', '2026-04-01T00:00:00Z')
ON CONFLICT (org_id) DO UPDATE SET
  config = COALESCE(intake_org_settings.config, '{}'::jsonb) ||
    jsonb_build_object('linear', COALESCE(intake_org_settings.config->'linear', '{}'::jsonb) ||
      '{"repositoryByLinearProject":{"linear-project-1":"parity/beta"}}'::jsonb),
  updated_at = EXCLUDED.updated_at;

COMMIT;
SQL
}
