# Verbatim SQL from factory-intake-reroute-fixtures.sql. Usage: . sql/factory-intake-reroute-fixtures.sh; factory_intake_reroute_fixtures_sql | psql ...
factory_intake_reroute_fixtures_sql() {
  cat <<'SQL'
-- Load after factory-intake-order-fixtures.sql; keep every change inside its fixture scope.
BEGIN;
UPDATE factory_intake_route_locks SET intake_order = '["alpha","work","new","zebra"]'
WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000001';

UPDATE factory_intake_routes SET
    when_condition = '{"operator":"AND","conditions":[{"field":"item.title","operator":"contains","value":"Match"}]}',
    board_key = CASE WHEN position = 1 THEN 'new' ELSE board_key END
WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000001' AND position < 3;
UPDATE factory_intake_routes SET phase_key = 'landing'
WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000002' AND position = 3;
UPDATE factory_intake_routes SET board_key = 'work', phase_key = 'landing'
WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000005' AND position = 0;

-- Both the oldest issue and the tied early pull requests must be considered. Over 200
-- newer untouched cards keep them out of a bounded scan even when it filters first.
UPDATE factory_work_items SET title = CASE
    WHEN right(id::text,12)::int = 6 OR right(id::text,12)::int BETWEEN 12 AND 203 THEN 'Quiet ' || id
    ELSE 'Match ' || id END
WHERE id::text LIKE 'e3110000-%';
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('e3110000-0000-4000-8000-' || lpad(i::text,12,'0'))::uuid, 'local',
    'e3100000-0000-4000-8000-000000000001', 'Quiet ' || i,
    '2026-01-01'::timestamptz + make_interval(secs => i), '2026-01-02'
FROM generate_series(207,225) i;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at)
SELECT ('e3120000-0000-4000-8000-' || right(id::text,12))::uuid, org_id, factory_project_id, id::text,
    'work', '["landing"]', '[]', '{}', 'local', created_at, updated_at
FROM factory_work_items WHERE id::text LIKE 'e3110000-%' AND right(id::text,12)::int BETWEEN 207 AND 225;

UPDATE factory_board_items b SET
    board = CASE WHEN card.n IN (2,4,11) THEN NULL
                 WHEN card.n IN (3,7,8,10) THEN 'zebra'
                 WHEN card.n IN (5,6) THEN 'alpha'
                 WHEN card.n = 9 THEN 'uninstalled' ELSE 'work' END,
    stages = CASE card.n WHEN 4 THEN '["review"]'::jsonb WHEN 8 THEN '["landing","done"]'::jsonb
                            WHEN 10 THEN '["done"]'::jsonb ELSE '["landing"]'::jsonb END,
    sessions = CASE WHEN card.n = 7 THEN '{"review":null}'::jsonb ELSE '{}'::jsonb END,
    created_at = CASE WHEN card.n = 2 THEN b.created_at + interval '1 second' ELSE b.created_at END
FROM (SELECT id, right(id::text,12)::int AS n FROM factory_board_items
      WHERE id::text LIKE 'e3120000-%' AND right(id::text,12)::int <= 203) card
WHERE b.id = card.id;

-- An attached issue predates the primary PR and must not decide its placement facts.
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
    external_id, labels, role, metadata, created_at, updated_at)
SELECT gen_random_uuid(), org_id, factory_project_id, work_item_id, provider, integration_id, 'issue',
    'earlier-attachment', '[]', 'attached', '{}', created_at - interval '1 day', updated_at
FROM factory_work_item_sources WHERE work_item_id = 'e3110000-0000-4000-8000-000000000002';

-- Project 2 has a custom Review board. Project 5 still uses the retired built-in one.
UPDATE factory_work_items SET factory_project_id = 'e3100000-0000-4000-8000-000000000002'
WHERE id = 'e3110000-0000-4000-8000-000000000204';
UPDATE factory_work_item_sources SET factory_project_id = 'e3100000-0000-4000-8000-000000000002'
WHERE work_item_id = 'e3110000-0000-4000-8000-000000000204';
UPDATE factory_board_items SET board = 'review', stages = '["intake"]',
    factory_project_id = CASE WHEN id = 'e3120000-0000-4000-8000-000000000204'
                              THEN 'e3100000-0000-4000-8000-000000000002' ELSE factory_project_id END
WHERE id IN ('e3120000-0000-4000-8000-000000000204','e3120000-0000-4000-8000-000000000205');
COMMIT;
SQL
}
