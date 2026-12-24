BEGIN;
DROP TRIGGER IF EXISTS parity_refuse_sandbox_revision ON factory_sandbox_env_revisions;
DROP FUNCTION IF EXISTS parity_refuse_sandbox_revision();
DELETE FROM audit_events WHERE org_id = 'local' AND factory_project_id = '$project'
  AND targets::jsonb @> '[{"id":"$name"}]';
DELETE FROM factory_sandbox_envs WHERE org_id = 'local' AND project_id = '$project' AND name = '$name';
DELETE FROM factory_sandbox_env_revisions WHERE org_id = 'local' AND project_id = '$project';
COMMIT;

CREATE FUNCTION parity_refuse_sandbox_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'synthetic revision write failure';
END $$;
CREATE TRIGGER parity_refuse_sandbox_revision BEFORE INSERT OR UPDATE ON factory_sandbox_env_revisions
FOR EACH ROW EXECUTE FUNCTION parity_refuse_sandbox_revision();
