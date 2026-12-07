# Verbatim SQL from skill-overrides-read-fixtures.sql. Usage: . sql/skill-overrides-read-fixtures.sh; skill_overrides_read_fixtures_sql | psql ...
skill_overrides_read_fixtures_sql() {
  cat <<'SQL'
-- Disposable-lab fixtures for the project-scoped GET /web/factory/skills overlay.
-- Run after project-storage-fixtures.sql in the disposable Factory recording database.
-- Requires the server to have created factory_skill_overrides once.
-- Re-runnable: fixed ids are deleted and inserted again. Timestamps are fixed.
-- base_hash values are fixed strings, so originalChanged is true for every seeded edit.
-- An unchanged-original case needs base_hash = sha256(original raw on disk); the runner computes it.

BEGIN;
SET LOCAL TIME ZONE 'UTC';

DO $$
BEGIN
  IF to_regclass('factory_skill_overrides') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the factory_skill_overrides table exists before loading fixtures';
  END IF;
END $$;

DELETE FROM factory_skill_overrides WHERE id IN (
  '7a000000-0000-4000-8000-000000000001', '7a000000-0000-4000-8000-000000000002',
  '7a000000-0000-4000-8000-000000000003', '7a000000-0000-4000-8000-000000000004',
  '7a000000-0000-4000-8000-000000000005', '7a000000-0000-4000-8000-000000000006',
  '7a000000-0000-4000-8000-000000000007');

INSERT INTO factory_skill_overrides (
  id, org_id, factory_project_id, skill_name, content, base_hash, kind, updated_by, updated_at
) VALUES
  -- Edit of a shipped built-in skill: catalog shows it with edited info and originalChanged.
  ('7a000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
   'factory-review', E'---\nname: factory-review\ndescription: Project review\n---\nEdited review body.',
   'parity-stale-base-review', 'edit', 'local', '2026-01-05T10:00:00.000Z'),
  -- User-created skill with no original: listed with origin project.
  ('7a000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
   'parity-custom-scout', E'---\nname: parity-custom-scout\ndescription: Scout helper\n---\nScout body.',
   'parity-created-base', 'created', 'local', '2026-01-05T10:01:00.000Z'),
  -- Created row whose name an original takes: becomes that original's edit, not a project skill.
  ('7a000000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000001',
   'factory-plan', E'---\nname: factory-plan\ndescription: Shadowed plan\n---\nShadow body.',
   'parity-created-shadow-base', 'created', 'local', '2026-01-05T10:02:00.000Z'),
  -- Edit of a name with no original: dropped from the catalog.
  ('7a000000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000001',
   'parity-orphan-edit', E'---\nname: parity-orphan-edit\ndescription: Orphan\n---\nOrphan body.',
   'parity-orphan-base', 'edit', 'local', '2026-01-05T10:03:00.000Z'),
  -- Created skill whose frontmatter name mismatches its row name: error field present.
  ('7a000000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000001',
   'parity-bad-created', E'---\nname: other-name\ndescription: Mismatch\n---\nBad body.',
   'parity-bad-created-base', 'created', 'local', '2026-01-05T10:04:00.000Z'),
  -- Same skill name in another project: must not appear in project one.
  ('7a000000-0000-4000-8000-000000000006', 'local', 'a1000000-0000-4000-8000-000000000002',
   'factory-build', E'---\nname: factory-build\ndescription: Other project\n---\nOther body.',
   'parity-stale-base-build', 'edit', 'local', '2026-01-05T10:05:00.000Z'),
  -- Same skill name in another org: must not leak into the local org's project one.
  ('7a000000-0000-4000-8000-000000000007', 'other-org', 'a1000000-0000-4000-8000-000000000001',
   'factory-review', E'---\nname: factory-review\ndescription: Foreign org\n---\nForeign body.',
   'parity-stale-base-foreign', 'edit', 'other-org', '2026-01-05T10:06:00.000Z');

COMMIT;
SQL
}
