DROP TRIGGER IF EXISTS parity_reject_skill_audit ON audit_events;
DROP FUNCTION IF EXISTS parity_reject_skill_audit();
DROP TRIGGER IF EXISTS parity_reject_skill_revision ON factory_skill_override_revisions;
DROP FUNCTION IF EXISTS parity_reject_skill_revision();

BEGIN;
DELETE FROM audit_events WHERE factory_project_id = '$project' AND action LIKE 'factory.skill.%';
DELETE FROM factory_skill_overrides WHERE org_id = 'local' AND factory_project_id = '$project';
DELETE FROM factory_skill_override_revisions WHERE org_id = 'local' AND factory_project_id = '$project';
COMMIT;

SELECT jsonb_build_object(
  'overrides', (SELECT coalesce(jsonb_agg(to_jsonb(s) - 'id' - 'updated_at' ORDER BY s.skill_name), '[]'::jsonb)
    FROM factory_skill_overrides s WHERE s.org_id = 'local' AND s.factory_project_id = '$project'),
  'revisions', (SELECT coalesce(jsonb_agg(to_jsonb(r) - 'id' - 'updated_at' ORDER BY r.org_id, r.factory_project_id), '[]'::jsonb)
    FROM factory_skill_override_revisions r WHERE r.org_id = 'local' AND r.factory_project_id = '$project'),
  'audit', (SELECT coalesce(jsonb_agg(to_jsonb(a) - 'id' - 'occurred_at' ORDER BY a.ctid), '[]'::jsonb)
    FROM audit_events a WHERE a.factory_project_id = '$project' AND a.action LIKE 'factory.skill.%')
);

INSERT INTO factory_skill_overrides (id, org_id, factory_project_id, skill_name, content, base_hash, kind, updated_by, updated_at)
VALUES ('7b000000-0000-4000-8000-000000000001', 'local', '$project', 'parity-orphan-replace',
        E'---\\nname: parity-orphan-replace\\ndescription: orphan\\n---\\norphan', 'orphan-base', 'edit', 'local', now());

CREATE FUNCTION parity_reject_skill_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'intentional skill revision failure'; END $$;
CREATE TRIGGER parity_reject_skill_revision BEFORE UPDATE ON factory_skill_override_revisions
  FOR EACH ROW WHEN (NEW.org_id = 'local' AND NEW.factory_project_id = 'a1000000-0000-4000-8000-000000000001')
  EXECUTE FUNCTION parity_reject_skill_revision();

CREATE FUNCTION parity_reject_skill_audit() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'intentional skill audit failure'; END $$;
CREATE TRIGGER parity_reject_skill_audit BEFORE INSERT ON audit_events
  FOR EACH ROW WHEN (NEW.action = 'factory.skill.created' AND
      NEW.targets::jsonb @> '[{"id":"parity-audit-unavailable","type":"skill"}]'::jsonb)
  EXECUTE FUNCTION parity_reject_skill_audit();
