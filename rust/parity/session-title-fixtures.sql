BEGIN;
SET LOCAL TIME ZONE 'UTC';
DO $$
BEGIN
  IF current_database() !~ '^scarlett_rust_parity(_[0-9]+_[0-9]+)?$'

     OR to_regclass('source_control_sessions') IS NULL
     OR to_regclass('scarlett_threads') IS NULL
     OR to_regclass('factory_run_bindings') IS NULL
     OR NOT EXISTS (SELECT 1 FROM factory_project_repositories WHERE id = 'e1000000-0000-4000-8000-000000000014') THEN
    RAISE EXCEPTION 'load the disposable project-storage and session-row fixtures first';
  END IF;
END $$;

DROP TRIGGER IF EXISTS parity_title_fail_session_update ON source_control_sessions;
DROP FUNCTION IF EXISTS parity_title_fail_session_update();
DELETE FROM factory_run_bindings WHERE id BETWEEN
  '76600000-0000-4000-8000-000000000001' AND '76600000-0000-4000-8000-000000000002';
DELETE FROM scarlett_messages WHERE thread_id LIKE 'parity-title-%';
DELETE FROM scarlett_threads WHERE id LIKE 'parity-title-%';
DELETE FROM audit_events WHERE org_id = 'local' AND action = 'factory.session.owner_transferred';
DELETE FROM source_control_sessions WHERE id BETWEEN
  '76500000-0000-4000-8000-000000000001' AND '76500000-0000-4000-8000-000000000012';
DELETE FROM memory_settings WHERE id = '76700000-0000-4000-8000-000000000001';
DELETE FROM model_provider_credentials WHERE id = '76800000-0000-4000-8000-000000000001';

INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76500000-0000-4000-8000-000000000001','parity-title-main','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/title-main','main','Fixture title','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000002','parity-title-wide','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/title-wide','main','Fixture title','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000003','parity-title-private','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/title-private','main','Fixture title','private','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000004','parity-title-legacy','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/title-legacy','main','Fixture title','private','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000005','parity-title-other-user','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','fixture/title-other-user','main','Fixture title','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000006','parity-title-other-org','e1000000-0000-4000-8000-000000000012','a1000000-0000-4000-8000-000000000011','other-org','local','fixture/title-other-org','main','Fixture title','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000007','parity-title-no-thread','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/title-no-thread','main','Fixture title','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000008','parity-title-late-failure','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/title-late-failure','main','Fixture title','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000009','parity-title-trim','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/title-trim','main','Fixture title','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000010','parity-title-transfer','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','fixture/title-transfer','main','Transfer fixture title','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000011','parity-title-transfer-bare','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','fixture/title-transfer-bare','main','Transfer bare fixture title','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000012','parity-title-generated','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/title-generated','main','Generated before','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');

UPDATE source_control_sessions SET resources_migrated_at=created_at, visibility_checked_at=created_at
WHERE id BETWEEN '76500000-0000-4000-8000-000000000001' AND '76500000-0000-4000-8000-000000000012';

INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('parity-title-main','a1000000-0000-4000-8000-000000000012','Original own title','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:02Z'),
  ('parity-title-main-old','a1000000-0000-4000-8000-000000000012','Original old stamp','{"factorySessionId":"parity-title-main"}','2026-01-01T00:00:00Z','2026-01-01T00:00:03Z'),
  ('parity-title-main-newest','a1000000-0000-4000-8000-000000000012','Original newest stamp','{"factorySessionId":"parity-title-main","keep":"thread-metadata-preserved"}','2026-01-01T00:00:00Z','2026-01-01T00:00:04Z'),
  ('parity-title-main-fork','a1000000-0000-4000-8000-000000000012','Forked-session decoy','{"factorySessionId":"parity-title-main","forkedSubagent":true}','2026-01-01T00:00:00Z','2026-01-01T00:00:50Z'),
  ('parity-title-main-wrong-resource','peer-user','Wrong resource decoy','{"factorySessionId":"parity-title-main"}','2026-01-01T00:00:00Z','2026-01-01T00:00:30Z'),
  ('parity-title-main-unstamped','a1000000-0000-4000-8000-000000000012','Unstamped decoy','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:20Z'),
  ('parity-title-wide','a1000000-0000-4000-8000-000000000012','Wide before','["not","object","metadata"]','2026-01-01T00:00:00Z','2026-01-01T00:00:01Z'),
  ('parity-title-private','a1000000-0000-4000-8000-000000000012','Private own before','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:01Z'),
  ('parity-title-private-project-stamp','a1000000-0000-4000-8000-000000000012','Private project stamp decoy','{"factorySessionId":"parity-title-private"}','2026-01-01T00:00:00Z','2026-01-01T00:00:30Z'),
  ('parity-title-private-legacy','parity-title-private','Private legacy before','{"factorySessionId":"parity-title-private","keep":"legacy-metadata"}','2026-01-01T00:00:00Z','2026-01-01T00:00:40Z'),
  ('parity-title-legacy','a1000000-0000-4000-8000-000000000012','Historical run before','{"keep":"historical-metadata"}','2026-01-01T00:00:00Z','2026-01-01T00:00:10Z'),
  ('parity-title-late-failure','a1000000-0000-4000-8000-000000000012','Late failure before','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:01Z'),
  ('parity-title-trim','a1000000-0000-4000-8000-000000000012','Trim before','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:05.000100Z'),
  ('parity-title-trim-stamp','a1000000-0000-4000-8000-000000000012','Same millisecond decoy','{"factorySessionId":"parity-title-trim"}','2026-01-01T00:00:00Z','2026-01-01T00:00:05.000600Z'),
  ('parity-title-transfer','a1000000-0000-4000-8000-000000000012','Transfer thread','{"factorySessionId":"parity-title-transfer"}','2026-01-01T00:00:00Z','2026-01-01T00:00:01Z');

INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('parity-title-generated','a1000000-0000-4000-8000-000000000012','Generated thread before','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:01Z');

INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "resourceId") VALUES
  ('parity-title-generated-user','parity-title-generated','{"format":2,"parts":[{"type":"text","text":"Explain how to rotate a database credential safely."}]}','user','v2','2026-01-01T00:00:02Z','a1000000-0000-4000-8000-000000000012'),
  ('parity-title-generated-assistant','parity-title-generated','{"format":2,"parts":[{"type":"text","text":"Use a staged rotation and verify the new credential before revoking the old one."}]}','assistant','v2','2026-01-01T00:00:03Z','a1000000-0000-4000-8000-000000000012');

INSERT INTO memory_settings (id, org_id, user_id, observer_model_id, created_at, updated_at) VALUES
  ('76700000-0000-4000-8000-000000000001','local','local','openai/oracle-model','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');

INSERT INTO model_provider_credentials (id, org_id, user_id, provider, type, data, created_at, updated_at) VALUES
  ('76800000-0000-4000-8000-000000000001','local','local','openai','api_key','{"type":"api_key","key":"oracle"}','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');

UPDATE scarlett_threads
SET "createdAtZ" = "createdAt" AT TIME ZONE 'UTC', "updatedAtZ" = "updatedAt" AT TIME ZONE 'UTC'
WHERE id LIKE 'parity-title-%';
INSERT INTO factory_run_bindings (
  id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
  session_id, branch, status, created_at
) VALUES (
  '76600000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000012',
  '72100000-0000-4000-8000-000000000001','builder','parity-title-private',
  'a1000000-0000-4000-8000-000000000012','parity-title-private','fixture/private-run',
  'revoked','2026-01-01T00:00:00Z'
), (
  '76600000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000012',
  '72100000-0000-4000-8000-000000000001','builder','parity-title-legacy',
  'a1000000-0000-4000-8000-000000000012','parity-title-legacy','fixture/legacy-revoked-run',
  'revoked','2026-01-01T00:00:00Z'
);
CREATE OR REPLACE FUNCTION parity_title_fail_session_update() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.session_id = 'parity-title-late-failure' THEN
    RAISE EXCEPTION 'fixture sidebar rename failed';
  END IF;
  RETURN NEW;
END
$$;
CREATE TRIGGER parity_title_fail_session_update
BEFORE UPDATE ON source_control_sessions
FOR EACH ROW EXECUTE FUNCTION parity_title_fail_session_update();
COMMIT;
