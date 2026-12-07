# Verbatim SQL from factory-intake-order-fixtures.sql. Usage: . sql/factory-intake-order-fixtures.sh; factory_intake_order_fixtures_sql | psql ...
factory_intake_order_fixtures_sql() {
  cat <<'SQL'
-- Disposable isolated parity database only. Every synthetic row is confined to the e310 prefix.
BEGIN;
DELETE FROM factory_work_item_sources WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_board_items WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_work_items WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_intake_routes WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_intake_route_locks WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_board_phases WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_boards WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_board_definition_versions WHERE factory_project_id LIKE 'e3100000-%';
DELETE FROM factory_projects WHERE id::text LIKE 'e3100000-%';

INSERT INTO factory_projects (id, org_id, created_by, name, auto_run_enabled, self_review_enabled, created_at, updated_at)
SELECT ('e3100000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
       CASE WHEN i = 8 THEN 'other-org' ELSE 'local' END, 'local', 'Intake order ' || i,
       i = 7, i <> 7, '2026-01-01', '2026-01-01'
FROM generate_series(1, 9) i;

INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
SELECT gen_random_uuid(), p.org_id, p.id::text, b.key, b.name, b.pos, 1, b.actor, '2026-01-01', b.actor, '2026-01-01'
FROM (VALUES
    (1,'work','Work renamed', 0, 'local'), (1,'new','New team', 3, 'local'),
    (1,'zebra','Zebra', 1, 'local'), (1,'alpha','Alpha', 1, 'local'),
    (2,'work','Work', 0, 'local'), (2,'review','Owned Review', 1, 'local'),
    (2,'invalid','Cannot load', 2, 'local'),
    (4,'custom','Custom only', 0, 'local'), (5,'work','Work', 0, 'local'),
    (6,'review','Review', 0, 'factory'),
    (7,'migrated','Migrated custom board', 0, 'local'),
    (8,'hidden','Foreign board', 0, 'other-user'),
(9,'work','Route work',0,'local'), (9,'new','Route new',1,'local'),
(9,'zebra','Route zebra',2,'local'), (9,'alpha','Route alpha',3,'local')
) AS b(project,key,name,pos,actor)
JOIN factory_projects p ON p.id::text = 'e3100000-0000-4000-8000-' || lpad(b.project::text,12,'0');

INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name,
    kind, runner, next_phases, auto_start, tools)
SELECT gen_random_uuid(), b.org_id, b.factory_project_id, b.board_key, v.key, v.pos, v.name,
       v.kind, v.runner::jsonb, v.moves::jsonb, false, v.tools::jsonb
FROM factory_boards b
CROSS JOIN LATERAL (
    SELECT 'landing', 0, 'Landing', 'resting', NULL, '["done"]', NULL
      WHERE b.board_key NOT IN ('invalid','review','migrated')
    UNION ALL SELECT 'done', 1, 'Done', 'terminal', NULL, '[]', NULL
      WHERE b.board_key NOT IN ('invalid','review','migrated')
    UNION ALL SELECT 'invalid', 0, 'Invalid initial', 'terminal', NULL, '[]', NULL
      WHERE b.board_key = 'invalid'
    UNION ALL SELECT 'intake', 0, 'Intake', 'resting', NULL, '["review","done","canceled"]', NULL
      WHERE b.board_key = 'review'
    UNION ALL SELECT 'review', 1, 'Reviewing', 'working', '{"context":"review","skill":"factory-review"}',
        '["intake","done","canceled"]', '["factory_review_source","factory_record_review_verdict"]'
      WHERE b.board_key = 'review'
    UNION ALL SELECT 'done', 2, 'Done', 'terminal', NULL, '["review"]', NULL WHERE b.board_key = 'review'
    UNION ALL SELECT 'canceled', 3, 'Canceled', 'terminal', NULL, '["review"]', NULL WHERE b.board_key = 'review'
    UNION ALL SELECT 'entrance', 0, 'Entrance', 'resting', NULL, '["build-it","self-check"]', NULL
      WHERE b.board_key = 'migrated'
    UNION ALL SELECT 'build-it', 1, 'Build it', 'working', '{"context":"work"}', '["self-check","external-review"]', NULL
      WHERE b.board_key = 'migrated'
    UNION ALL SELECT 'self-check', 2, 'Self check', 'working', '{"context":"review"}', '["build-it","external-review"]',
        '["factory_record_review_verdict"]' WHERE b.board_key = 'migrated'
    UNION ALL SELECT 'external-review', 3, 'External review', 'working', '{"context":"review"}', '["finished"]',
        '["factory_review_source"]' WHERE b.board_key = 'migrated'
    UNION ALL SELECT 'finished', 4, 'Finished', 'terminal', NULL, '[]', NULL WHERE b.board_key = 'migrated'
) v(key,pos,name,kind,runner,moves,tools)
WHERE b.factory_project_id LIKE 'e3100000-%';

WITH rules_done(defaults) AS (VALUES ('["outside-authors","outside-author-pull-requests","pull-requests","closed-completed","closed-canceled","reopened","pull-request-merged","pull-request-closed","pull-request-closed-issue","pull-request-updated","pull-request-review-requested","linked-pull-request","everything-else"]'::jsonb))
INSERT INTO factory_intake_route_locks (id, org_id, factory_project_id, locked_at, seeded_defaults, intake_order, intake_order_origin, intake_evaluator)
SELECT gen_random_uuid(), 'local', 'e3100000-0000-4000-8000-' || lpad(i::text,12,'0'), '2026-01-01',
    defaults,
    CASE i WHEN 1 THEN '["work","missing","work"]'::jsonb
        WHEN 5 THEN '["work"]'::jsonb
        WHEN 9 THEN '["alpha","work","new","zebra"]'::jsonb END,
    CASE i WHEN 1 THEN 'explicit' WHEN 5 THEN 'explicit' WHEN 9 THEN 'explicit' END,
    CASE i WHEN 1 THEN 'intake-order' WHEN 2 THEN 'route-list' WHEN 9 THEN 'intake-order' END
FROM rules_done, unnest(ARRAY[1,2,4,5,9]) i;

INSERT INTO factory_intake_routes (id, org_id, factory_project_id, name, enabled, position, when_condition,
    board_key, phase_key, on_events, join_closed_issue, opened_files_pull_requests, outsider_pull_requests_gated,
    revision, created_by, created_at, updated_by, updated_at)
SELECT gen_random_uuid(), 'local', 'e3100000-0000-4000-8000-' || lpad(i::text,12,'0'), name, enabled, pos, predicate::jsonb,
    board, phase, on_events::jsonb, join_issue, files_pr, gate, 1, 'local', '2026-01-01', 'local', '2026-01-01'
FROM (VALUES
   (1, 'Work issue fallback', true, 0, NULL, 'work', NULL, '["work_item.opened"]', false, true, false),
   (1, 'Work PR fallback', true, 1, NULL, 'work', NULL, '["pull_request.opened"]', false, true, false),
   (1, 'Issue only to Alpha', true, 2, '{"operator":"AND","conditions":[{"field":"source.kind","operator":"equals","value":"issue"}]}',
        'alpha', NULL, '["work_item.opened"]', false, true, false),
   (1, 'Disabled route', false, 3, NULL, 'zebra', NULL, NULL, false, true, false),
   (1, 'Move-only rule', true, 4, NULL, 'new', NULL, '["pull_request.opened"]', false, false, false),
   (2, 'Invalid board row', true, 0, NULL, 'invalid', NULL, NULL, false, true, false),
   (2, 'Default for PR', true, 1, NULL, 'review', 'review', '["pull_request.opened"]', false, true, false),
   (2, 'Orphan route', true, 2, NULL, 'gone', NULL, NULL, false, true, false),
   (2, 'Terminal route', true, 3, NULL, 'work', 'done', NULL, false, true, false),
   (2, 'Retired join', false, 4, NULL, 'work', 'landing', '["pull_request.opened"]', true, false, false),
   (5, 'Retired review lane', true, 0, NULL, 'review', 'review', '["pull_request.opened"]', false, true, false),
   (9, 'Route work fallback', true, 0, NULL, 'work', NULL, NULL, false, true, false),
   (9, 'Route alpha fallback', true, 1, NULL, 'alpha', NULL, NULL, false, true, false)
) r(i,name,enabled,pos,predicate,board,phase,on_events,join_issue,files_pr,gate);

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('e3110000-0000-4000-8000-' || lpad(i::text,12,'0'))::uuid, 'local',
   'e3100000-0000-4000-8000-' || CASE WHEN i = 205 THEN '000000000005' WHEN i = 206 THEN '000000000006' ELSE '000000000001' END,
   'Intake sample ' || i, '2026-01-01'::timestamptz + make_interval(secs => i), '2026-01-02'
FROM generate_series(1,206) i;

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at)
SELECT ('e3120000-0000-4000-8000-' || right(w.id::text,12))::uuid, w.org_id, w.factory_project_id, w.id::text,
    CASE WHEN right(w.id::text, 12)::integer >= 205 THEN 'review' ELSE 'work' END,
    CASE WHEN right(w.id::text, 12)::integer = 205 THEN '["review"]'::jsonb
         WHEN right(w.id::text, 12)::integer = 8 THEN '["landing","done"]'::jsonb
         ELSE '["done"]'::jsonb END, '[]', '{}', 'local',
    w.created_at, w.updated_at
FROM factory_work_items w WHERE w.id::text LIKE 'e3110000-%';

INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
   external_id, labels, role, metadata, created_at, updated_at)
SELECT gen_random_uuid(), w.org_id, w.factory_project_id, w.id::text, 'github', 'fixture',
    CASE WHEN right(w.id::text, 12)::integer BETWEEN 2 AND 4 OR right(w.id::text,12)::integer = 205
         THEN 'pull-request' ELSE 'issue' END,
    w.id::text, '["parity"]', 'origin', '{"authorTrusted":true}', w.created_at, w.updated_at
FROM factory_work_items w WHERE w.id::text LIKE 'e3110000-%' AND right(w.id::text, 12)::integer < 206;
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('e3110000-0000-4000-8000-000000000999','local','e3100000-0000-4000-8000-000000000009',
    'Route id only','2026-01-01','2026-01-02');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
    stage_history, sessions, created_by, created_at, updated_at)
VALUES ('e3120000-0000-4000-8000-000000000999','local','e3100000-0000-4000-8000-000000000009',
    'e3110000-0000-4000-8000-000000000999','alpha','["landing"]','[]','{}','local','2026-01-01','2026-01-02');
COMMIT;
SQL
}
