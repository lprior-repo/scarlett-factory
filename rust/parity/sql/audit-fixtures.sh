# Verbatim SQL from audit-fixtures.sql. Usage: . sql/audit-fixtures.sh; audit_fixtures_sql | psql ...
audit_fixtures_sql() {
  sed "s|\${SCARLETT_PARITY_DB:-scarlett_rust_parity}|${SCARLETT_PARITY_DB:-scarlett_rust_parity}|g" <<'SQL'
-- Disposable-lab fixtures for the GET /web/factory/projects/:id/audit differential.
-- Run only through the Rust parity harness, which guards the database.
-- Requires project-storage-fixtures.sql to have been loaded first (projects a1000000-...-0001/0002/0007).
-- Re-runnable: the fixture id prefix e2000000-0000-4000-8000-* is deleted and inserted again.
-- Timestamps are fixed whole minutes in UTC so both servers serialize identical ISO-millisecond cursors.

BEGIN;
SET LOCAL TIME ZONE 'UTC';

DO $$
BEGIN
  IF current_database() <> '${SCARLETT_PARITY_DB:-scarlett_rust_parity}' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
  IF to_regclass('audit_events') IS NULL
     OR to_regclass('factory_projects') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the audit and Factory schema exist, then load project-storage-fixtures.sql';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000001' AND org_id = 'local') THEN
    RAISE EXCEPTION 'load project-storage-fixtures.sql before audit-fixtures.sql';
  END IF;
END $$;

DELETE FROM audit_events WHERE id::text LIKE 'e2000000-0000-4000-8000-%';

-- Populated project a1000000-...-0001, org local: 240 rows (more than MAX_PAGE_SIZE 200).
-- Each three consecutive IDs share a timestamp; IDs break ties. Row 240 is newest at 10:00Z.
-- Actors by n % 5: 0 actor-a (name+avatar profile), 1 actor-b (name profile), 2 actor-c (avatar-only profile),
-- 3 actor-d (no profile), 4 'factory' (automation, not human).
-- Actions by n % 8: board.created, board.updated, skill.created, work_item.created, run.started, git.commit,
-- skill.updated, board.reset.
INSERT INTO audit_events (
  id, org_id, actor_id, actor_type, action, targets, metadata,
  factory_project_id, project_repository_id, context, occurred_at
)
SELECT
  ('e2000000-0000-4000-8000-' || lpad(to_hex(n), 12, '0'))::uuid,
  'local',
  CASE n % 5
    WHEN 0 THEN 'scarlett-parity-actor-a'
    WHEN 1 THEN 'scarlett-parity-actor-b'
    WHEN 2 THEN 'scarlett-parity-actor-c'
    WHEN 3 THEN 'scarlett-parity-actor-d'
    ELSE 'factory'
  END,
  CASE WHEN n % 5 = 4 THEN 'automation' ELSE 'human' END,
  'factory.' || (ARRAY['board.created','board.updated','skill.created','work_item.created',
                       'run.started','git.commit','skill.updated','board.reset'])[n % 8 + 1],
  '[]'::jsonb,
  CASE n % 5
    WHEN 0 THEN '{"__actorProfile":{"name":"Actor A","avatarUrl":"https://example.test/a.png"}}'
    WHEN 1 THEN '{"__actorProfile":{"name":"Actor B"}}'
    WHEN 2 THEN '{"__actorProfile":{"avatarUrl":"https://example.test/c.png"}}'
    ELSE '{}'
  END::jsonb,
  'a1000000-0000-4000-8000-000000000001',
  NULL,
  '{}'::jsonb,
  timestamptz '2026-06-01 08:41:00+00' + ((n - 1) / 3) * interval '1 minute'
FROM generate_series(1, 240) AS n;

-- Other-org rows: same project id string under org other-org (must never appear for org local).
INSERT INTO audit_events (id, org_id, actor_id, actor_type, action, targets, metadata,
  factory_project_id, project_repository_id, context, occurred_at) VALUES
  ('e2000000-0000-4000-8000-000000001001', 'other-org', 'scarlett-parity-actor-a', 'human',
   'factory.board.created', '[]', '{"__actorProfile":{"name":"Other Org Actor"}}',
   'a1000000-0000-4000-8000-000000000001', NULL, '{}', timestamptz '2026-06-01 10:00:00+00'),
  ('e2000000-0000-4000-8000-000000001002', 'other-org', 'scarlett-parity-actor-b', 'human',
   'factory.skill.created', '[]', '{}',
   'a1000000-0000-4000-8000-000000000001', NULL, '{}', timestamptz '2026-06-01 09:00:00+00');

-- Other-project rows in org local: project a1000000-...-0004 must never appear for project 0001.
INSERT INTO audit_events (id, org_id, actor_id, actor_type, action, targets, metadata,
  factory_project_id, project_repository_id, context, occurred_at) VALUES
  ('e2000000-0000-4000-8000-000000001101', 'local', 'scarlett-parity-actor-a', 'human',
   'factory.board.created', '[]', '{}',
   'a1000000-0000-4000-8000-000000000004', NULL, '{}', timestamptz '2026-06-01 10:00:00+00'),
  ('e2000000-0000-4000-8000-000000001102', 'local', 'factory', 'automation',
   'factory.run.started', '[]', '{}',
   'a1000000-0000-4000-8000-000000000004', NULL, '{}', timestamptz '2026-06-01 07:00:00+00');

-- Project a1000000-...-0007 belongs to org other-org; its rows are visible only to that org.
INSERT INTO audit_events (id, org_id, actor_id, actor_type, action, targets, metadata,
  factory_project_id, project_repository_id, context, occurred_at) VALUES
  ('e2000000-0000-4000-8000-000000001201', 'other-org', 'scarlett-parity-actor-b', 'human',
   'factory.board.updated', '[]', '{}',
   'a1000000-0000-4000-8000-000000000007', NULL, '{}', timestamptz '2026-06-01 10:00:00+00');

-- a1000000-...-0002 (empty project) intentionally has no audit rows.

COMMIT;
SQL
}
