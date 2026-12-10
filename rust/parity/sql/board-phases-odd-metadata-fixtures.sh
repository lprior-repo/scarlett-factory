# Verbatim SQL from board-phases-odd-metadata-fixtures.sql. Usage: . sql/board-phases-odd-metadata-fixtures.sh; board_phases_odd_metadata_fixtures_sql | psql ...
# Legacy `work_items` rows whose unconstrained JSONB metadata holds every JSON value type, in their own
# project so the starter fixture's counts stay unchanged. Each must still be listed by the original.
board_phases_odd_metadata_fixtures_sql() {
  cat <<'SQL'
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DELETE FROM work_items WHERE id::text LIKE 'd5200000-0000-4000-8000-%';

INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('d5000000-0000-4000-8000-000000000008','local','local','Odd metadata project',now(),now())
ON CONFLICT (id) DO NOTHING;

INSERT INTO work_items (id,org_id,factory_project_id,board,external_source,source_key,title,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at)
SELECT ('d5200000-0000-4000-8000-'||lpad(f.n::text,12,'0'))::uuid,
 'local',
 'd5000000-0000-4000-8000-000000000008',
 'work',
 jsonb_build_object('type','issue','integrationId','github','externalId','odd:'||lpad(f.n::text,3,'0'),
   'url','https://github.com/parity-fixture/odd/issues/'||lpad(f.n::text,3,'0')),
 'odd:'||lpad(f.n::text,3,'0'),
 'Odd metadata '||f.n,
 '["intake"]'::jsonb,
 '[]'::jsonb,
 '[]'::jsonb,
 f.metadata,
 1,
 'local',
 '2026-01-01T00:00:00Z',
 '2026-01-01T00:00:00Z'
FROM (VALUES
  (1, 'false'::jsonb), (2, '0'::jsonb), (3, '""'::jsonb), (4, 'true'::jsonb),
  (5, '5'::jsonb), (6, '"ab"'::jsonb), (7, '[]'::jsonb), (8, '["x",null,{"a":1}]'::jsonb),
  (9, NULL::jsonb)
) AS f(n, metadata);
COMMIT;
SQL
}
