# Verbatim SQL from factory-intake-reroute-apply-fixtures.sql. Usage: . sql/factory-intake-reroute-apply-fixtures.sh; factory_intake_reroute_apply_fixtures_sql | psql ...
factory_intake_reroute_apply_fixtures_sql() {
  cat <<'SQL'
-- Load after the reroute preview fixture, in the disposable database only.
BEGIN;
UPDATE factory_intake_routes SET id = ('e3130000-0000-4000-8000-' ||
    right(factory_project_id,1) || lpad(position::text,11,'0'))::uuid
WHERE factory_project_id LIKE 'e3100000-%';

-- A new arrival would be filed at a later phase. Reroute goes to the initial phase instead.
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name,
    kind, next_phases, auto_start)
VALUES ('e3130001-0000-4000-8000-000000000001', 'local', 'e3100000-0000-4000-8000-000000000001',
    'new','inside',2,'Inside','resting','["done"]',false);
UPDATE factory_intake_routes SET phase_key = 'inside' WHERE id = 'e3130000-0000-4000-8000-100000000001';

UPDATE factory_board_items SET revision = 7, changed_at = '2099-01-03T00:00:00.000Z',
    stage_history = '[{"stage":"landing","enteredAt":"2026-01-01T00:00:00.000Z","by":"fixture"}]'
WHERE id = 'e3120000-0000-4000-8000-000000000002';
UPDATE factory_board_items SET stage_history = '[{"stage":"intake","enteredAt":"2026-01-01T00:00:00.000Z","by":"fixture"}]'
WHERE id IN ('e3120000-0000-4000-8000-000000000204','e3120000-0000-4000-8000-000000000205');

INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at)
SELECT ('e3130002-0000-4000-8000-' || right(id::text,12))::uuid, org_id, id::text, 'before', '2026-01-02'
FROM factory_projects WHERE id::text LIKE 'e3100000-%' AND right(id::text,1) IN ('1','2','5','8');

INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id,
    idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, available_at, completed_at,
    created_at, updated_at)
SELECT ('e3130003-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid, org,
    'e3100000-0000-4000-8000-' || lpad(project::text,12,'0'), 'reroute-eval-' || n,
    'e3120000-0000-4000-8000-' || lpad(card::text,12,'0'), 'reroute-decision-' || n,
    '[]', '{"type":"transition","board":"work","stage":"done"}', status, 2, occurrence, '2099-01-01',
    CASE WHEN status = 'failed' THEN '2026-01-04'::timestamptz END, '2026-01-02', '2026-01-03'
FROM (VALUES (1,'local',1,3,'proposed',0), (2,'local',1,3,'failed',2),
    (3,'local',1,3,'queued',0), (4,'local',1,11,'proposed',0),
    (5,'other-org',1,3,'proposed',0), (6,'local',8,3,'proposed',0))
AS seed(n,org,project,card,status,occurrence);

INSERT INTO factory_attention_receipts (id, org_id, factory_project_id, user_id, kind, source_id,
    occurrence, state, read_at, created_at, updated_at)
SELECT ('e3130004-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid, org,
    'e3100000-0000-4000-8000-' || lpad(project::text,12,'0'), viewer, 'automation-' || kind,
    'e3130003-0000-4000-8000-' || lpad(decision::text,12,'0'), occurrence, 'read',
    '2026-01-03', '2026-01-03', '2026-01-03'
FROM (VALUES (1,'local',1,'local','proposed',1,0), (2,'local',1,'another','proposed',1,0),
    (3,'local',1,'local','proposed',1,1), (4,'local',1,'local','failed',1,0),
    (5,'local',1,'local','failed',2,2), (6,'local',1,'local','failed',2,1),
    (7,'local',1,'local','proposed',4,0), (8,'other-org',1,'local','proposed',1,0),
    (9,'local',8,'local','proposed',1,0)) AS seed(n,org,project,viewer,kind,decision,occurrence);
COMMIT;
SQL
}
