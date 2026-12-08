# Verbatim SQL for malformed work-item JSON shapes. Usage: . sql/work-item-malformed-fixtures.sh; work_item_malformed_fixtures_sql | psql ...
#
# One disposable project per shape (ids a1000000-0000-4000-8000-0000000000e0..ec), so an original
# throw on one card cannot hide another shape's response. Each project holds exactly one card on
# board 'work'. The JSON columns are NOT NULL but accept any JSON value
# (storage/domains/work-items/work-item-schema.js:136-138). createdAt is a timestamp NOT NULL
# column (work-item-schema.js:148), so no malformed createdAt can be stored.
work_item_malformed_fixtures_sql() {
  cat <<'SQL'
BEGIN;
INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
SELECT ('a1000000-0000-4000-8000-0000000000' || p)::uuid, 'local', 'local', 'Malformed shape ' || p,
       '2026-02-01', '2026-02-01', '2026-02-01'
FROM (VALUES ('e0'), ('e1'), ('e2'), ('e3'), ('e4'), ('e5'), ('e6'), ('e7'), ('e8'), ('e9'), ('ea'), ('eb'), ('ec')) AS cases(p)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('71600000-0000-4000-8000-0000000000' || p)::uuid, 'local', ('a1000000-0000-4000-8000-0000000000' || p)::uuid,
       'Malformed shape ' || p, '2026-02-01', '2026-02-01'
FROM (VALUES ('e0'), ('e1'), ('e2'), ('e3'), ('e4'), ('e5'), ('e6'), ('e7'), ('e8'), ('e9'), ('ea'), ('eb'), ('ec')) AS cases(p)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, metadata, created_by, created_at, updated_at, changed_at)
SELECT ('72600000-0000-4000-8000-0000000000' || p)::uuid, 'local', ('a1000000-0000-4000-8000-0000000000' || p)::uuid,
       ('71600000-0000-4000-8000-0000000000' || p)::uuid, 'work', stages::json, history::json, sessions::json,
       metadata::json, 'local', '2026-02-01', '2026-02-01', '2026-02-01'
FROM (VALUES
  ('e0', '["intake"]', '[]', '{"s1":{"startedBy":"same-actor"}}', '{}'),
  ('e1', '["intake"]', '{}', '{}', '{}'),
  ('e2', '["intake"]', '[]', 'null', '{}'),
  ('e3', '["intake"]', '[]', '[null]', '{}'),
  ('e4', '["intake"]', '[]', '"abc"', '{}'),
  ('e5', '["intake"]', '[]', '5', '{}'),
  ('e6', '["done"]', 'null', '{}', '{}'),
  ('e7', '["done"]', '[null]', '{}', '{}'),
  ('e8', '5', '[]', '{}', '{}'),
  ('e9', '["intake"]', '[]', '{}', '{"labels":5}'),
  ('ea', '{}', '[]', '{}', '{}'),
  ('eb', '"abc"', '[]', '{}', '{}'),
  ('ec', 'null', '[]', '{}', '{}')
) AS cases(p, stages, history, sessions, metadata)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at)
SELECT ('74600000-0000-4000-8000-0000000000' || p)::uuid, 'local', ('a1000000-0000-4000-8000-0000000000' || p)::uuid,
       'malformed-seed', '2026-02-01'
FROM (VALUES ('e0'), ('e1'), ('e2'), ('e3'), ('e4'), ('e5'), ('e6'), ('e7'), ('e8'), ('e9'), ('ea'), ('eb'), ('ec')) AS cases(p)
ON CONFLICT (org_id, factory_project_id) DO NOTHING;

-- Cold projects: no board version marker, so the first activity read seeds the Work board
-- (project-boards.js describe). `ed` has a done entry without enteredAt; `f2`-`f4` have `enteredAt`
-- values Date.parse reads as NaN, a date-only string and RFC 2822 (factory-card-activity-read.rs).
INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
SELECT ('a1000000-0000-4000-8000-0000000000' || p)::uuid, 'local', 'local', 'Malformed shape ' || p,
       '2026-02-01', '2026-02-01', '2026-02-01'
FROM (VALUES ('ed'), ('ee'), ('ef'), ('f2'), ('f3'), ('f4')) AS cases(p)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('71600000-0000-4000-8000-0000000000' || p)::uuid, 'local', ('a1000000-0000-4000-8000-0000000000' || p)::uuid,
       'Malformed shape ' || p, '2026-02-01', '2026-02-01'
FROM (VALUES ('ed'), ('ee'), ('ef'), ('f2'), ('f3'), ('f4')) AS cases(p)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, metadata, created_by, created_at, updated_at, changed_at)
SELECT ('72600000-0000-4000-8000-0000000000' || p)::uuid, 'local', ('a1000000-0000-4000-8000-0000000000' || p)::uuid,
       ('71600000-0000-4000-8000-0000000000' || p)::uuid, 'work', stages::json, history::json, '{}'::json,
       '{}'::json, 'local', '2026-02-01', '2026-02-01', '2026-02-01'
FROM (VALUES
  ('ed', '["done"]', '[{"stage":"done"}]'),
  ('ee', '["done"]', '[{"stage":"done","enteredAt":"2026-02-02T00:00:00Z"}]'),
  ('ef', '5', '[{"stage":"done","enteredAt":"2026-02-02T00:00:00Z"}]'),
  ('f2', '["done"]', '[{"stage":"done","enteredAt":false}]'),
  ('f3', '["done"]', '[{"stage":"done","enteredAt":"2026-02-02"}]'),
  ('f4', '["done"]', '[{"stage":"done","enteredAt":"Mon, 02 Feb 2026 00:00:00 GMT"}]')
) AS cases(p, stages, history)
ON CONFLICT (id) DO NOTHING;

-- Delegated shapes: a truthy non-string actor makes filter options refuse natively (factory-filter-options.rs
-- human_actor -> Shape), so native forwards these to the Node fallback.
INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
SELECT ('a1000000-0000-4000-8000-0000000000' || p)::uuid, 'local', 'local', 'Malformed shape ' || p,
       '2026-02-01', '2026-02-01', '2026-02-01'
FROM (VALUES ('f0'), ('f1')) AS cases(p)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('71600000-0000-4000-8000-0000000000' || p)::uuid, 'local', ('a1000000-0000-4000-8000-0000000000' || p)::uuid,
       'Malformed shape ' || p, '2026-02-01', '2026-02-01'
FROM (VALUES ('f0'), ('f1')) AS cases(p)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, metadata, created_by, created_at, updated_at, changed_at)
SELECT ('72600000-0000-4000-8000-0000000000' || p)::uuid, 'local', ('a1000000-0000-4000-8000-0000000000' || p)::uuid,
       ('71600000-0000-4000-8000-0000000000' || p)::uuid, 'work', stages::json, history::json, sessions::json,
       '{}'::json, 'local', '2026-02-01', '2026-02-01', '2026-02-01'
FROM (VALUES
  ('f0', '["intake"]', '[]', '{"s1":{"sessionId":"s1","startedBy":5}}'),
  ('f1', '["intake"]', '[{"stage":"intake","by":5,"enteredAt":"2026-02-02T00:00:00Z"}]', '{}')
) AS cases(p, stages, history, sessions)
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at)
SELECT ('74600000-0000-4000-8000-0000000000' || p)::uuid, 'local', ('a1000000-0000-4000-8000-0000000000' || p)::uuid,
       'malformed-seed', '2026-02-01'
FROM (VALUES ('f0'), ('f1')) AS cases(p)
ON CONFLICT (org_id, factory_project_id) DO NOTHING;

COMMIT;
SQL
}
