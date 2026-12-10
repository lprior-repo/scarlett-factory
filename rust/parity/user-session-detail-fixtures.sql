-- Synthetic GET /web/user-sessions/{id} capability fixtures; load after session-mutation-fixtures.sql.
-- Each non-owner row isolates one branch of the original's takeOwnership / switchModel / ownershipLock rules.
-- The lab's LocalFactoryAuth viewer is always `local`, the admin of org `local`.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DO $$
BEGIN
  IF current_database() <> 'scarlett_rust_parity'
     OR NOT EXISTS (SELECT 1 FROM source_control_sessions WHERE session_id = 'parity-title-other-user')
     OR NOT EXISTS (SELECT 1 FROM factory_project_repositories WHERE id = 'e1000000-0000-4000-8000-000000000014') THEN
    RAISE EXCEPTION 'load the session-title and session-mutation fixtures first';
  END IF;
END $$;
DELETE FROM factory_run_bindings WHERE id = '76600000-0000-4000-8000-000000000005';
DELETE FROM source_control_sessions WHERE id BETWEEN
  '76700000-0000-4000-8000-000000000001' AND '76700000-0000-4000-8000-000000000008';

INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, origin_session_id, created_at, updated_at
) VALUES
  ('76700000-0000-4000-8000-000000000001','parity-detail-owner','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/detail-owner','main','Detail owner','org',NULL,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76700000-0000-4000-8000-000000000002','parity-detail-peer-org','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','fixture/detail-peer-org','main','Detail peer org','org',NULL,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76700000-0000-4000-8000-000000000003','parity-detail-peer-factory','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:detail','fixture/detail-peer-factory','main','Detail peer factory','org',NULL,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76700000-0000-4000-8000-000000000004','parity-detail-peer-slack','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','slack/detail-peer','main','Detail peer slack','org',NULL,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76700000-0000-4000-8000-000000000005','parity-detail-peer-side','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','fixture/detail-peer-side','main','Detail peer side','org','parity-title-main','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76700000-0000-4000-8000-000000000006','parity-detail-peer-card','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','fixture/detail-peer-card','main','Detail peer card','org',NULL,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76700000-0000-4000-8000-000000000007','parity-detail-peer-noproject','e1000000-0000-4000-8000-000000000014',NULL,'local','peer-user','fixture/detail-peer-noproject','main','Detail peer no project','org',NULL,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76700000-0000-4000-8000-000000000008','parity-detail-peer-private','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','fixture/detail-peer-private','main','Detail peer private','private',NULL,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');

INSERT INTO factory_run_bindings (
  id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
  session_id, branch, status, created_at
) VALUES (
  '76600000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000012',
  '72100000-0000-4000-8000-000000000001','builder','parity-detail-peer-card',
  'a1000000-0000-4000-8000-000000000012','parity-detail-peer-card','fixture/detail-peer-card',
  'active','2026-01-01T00:00:00Z'
);
COMMIT;
