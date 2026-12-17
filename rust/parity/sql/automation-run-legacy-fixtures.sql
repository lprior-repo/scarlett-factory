-- Legacy-mode POST /automation-runs coverage served through startup
-- normalization: cards live only in work_items, and the boot-time split copy
-- lands them in the native tables before the server accepts requests. Run
-- only in the disposable parity database.
BEGIN;
DELETE FROM audit_events WHERE metadata::jsonb->>'requestId' LIKE '8b000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (SELECT id::text FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%');
DELETE FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE factory_project_id = 'd6000000-0000-4000-8000-000000000002';
DELETE FROM factory_board_items WHERE factory_project_id = 'd6000000-0000-4000-8000-000000000002';
DELETE FROM factory_work_items WHERE factory_project_id = 'd6000000-0000-4000-8000-000000000002';
DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = 'd6000000-0000-4000-8000-000000000002';
DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id = 'd6000000-0000-4000-8000-000000000002';
DELETE FROM factory_board_definition_versions WHERE org_id = 'local' AND factory_project_id = 'd6000000-0000-4000-8000-000000000002';
DELETE FROM work_items WHERE id::text LIKE 'd6200000-0000-4000-8000-%';

INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES ('d6000000-0000-4000-8000-000000000002', 'local', 'local', 'Legacy automation run',
        'org', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS work_items (
    id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, board text,
    external_source json, source_key text, claim_key text, parent_work_item_id text, title text NOT NULL,
    description text, stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL,
    metadata json, triage_type text, autonomy_armed_at timestamptz, plans_preapproved_at timestamptz,
    accepted_at timestamptz, comment_count integer NOT NULL DEFAULT 0, feed_activity_at timestamptz,
    revision integer NOT NULL DEFAULT 1, created_by text NOT NULL, updated_by text NOT NULL DEFAULT 'local',
    created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
);
ALTER TABLE work_items ADD COLUMN IF NOT EXISTS updated_by text NOT NULL DEFAULT 'local';
CREATE UNIQUE INDEX IF NOT EXISTS work_items_project_source_key_unique
    ON work_items(factory_project_id, source_key);
CREATE UNIQUE INDEX IF NOT EXISTS work_items_org_claim_key_unique
    ON work_items(org_id, claim_key);

INSERT INTO work_items
    (id,org_id,factory_project_id,board,external_source,source_key,parent_work_item_id,title,description,
     stages,stage_history,sessions,metadata,triage_type,revision,created_by,updated_by,created_at,updated_at)
VALUES
    ('d6200000-0000-4000-8000-000000000001','local','d6000000-0000-4000-8000-000000000002','work',
     NULL,NULL,NULL,'Legacy automation primary','Seeded card',
     '["planning"]','[]','{}','{}','triage',2,'local','local',
     '2026-01-10T00:00:00Z','2026-01-10T00:00:00Z'),
    ('d6200000-0000-4000-8000-000000000002','local','d6000000-0000-4000-8000-000000000002','work',
     NULL,NULL,NULL,'Legacy automation revision conflict','Seeded card',
     '["planning"]','[]','{}','{}','triage',1,'local','local',
     '2026-01-11T00:00:00Z','2026-01-11T00:00:00Z'),
    ('d6200000-0000-4000-8000-000000000003','local','d6000000-0000-4000-8000-000000000002','oracle',
     NULL,NULL,NULL,'Legacy automation unseated board','Seeded card',
     '["planning"]','[]','{}','{}','triage',2,'local','local',
     '2026-01-12T00:00:00Z','2026-01-12T00:00:00Z');

-- Ready Work board definition so the native automation path seats roles and
-- passes the migrated-workboard readiness gate at boot.
INSERT INTO factory_boards
    (id,org_id,factory_project_id,board_key,name,position,revision,created_by,created_at,updated_by,updated_at)
VALUES ('d6100000-0000-4000-8000-000000000001','local','d6000000-0000-4000-8000-000000000002',
        'work','Legacy automation work',0,1,'factory','2026-01-01T00:00:00Z','local','2026-01-01T00:00:00Z');

INSERT INTO factory_board_definition_versions
    (id,org_id,factory_project_id,version,seeded_boards,applied_migrations,updated_at)
VALUES ('d6300000-0000-4000-8000-000000000001','local','d6000000-0000-4000-8000-000000000002',
        'legacy-automation-seed','["work"]',
        '["self-review-switch-v1","auto-run-switch-v1","work-phase-runners-v1","work-phase-outcomes-v1"]',
        '2026-01-01T00:00:00Z');

INSERT INTO factory_board_phases
    (id,org_id,factory_project_id,board_key,phase_key,position,name,kind,runner,next_phases,auto_start,tools)
VALUES
    ('d6400000-0000-4000-8000-000000000001','local','d6000000-0000-4000-8000-000000000002','work','intake',0,'Intake','resting',NULL,'["planning"]',false,NULL),
    ('d6400000-0000-4000-8000-000000000002','local','d6000000-0000-4000-8000-000000000002','work','planning',1,'Planning','working',NULL,'["execute"]',false,NULL),
    ('d6400000-0000-4000-8000-000000000003','local','d6000000-0000-4000-8000-000000000002','work','execute',2,'Execute','working',NULL,'["pr-review"]',false,NULL),
    ('d6400000-0000-4000-8000-000000000004','local','d6000000-0000-4000-8000-000000000002','work','pr-review',3,'PR review','working',NULL,'["done"]',false,NULL),
    ('d6400000-0000-4000-8000-000000000005','local','d6000000-0000-4000-8000-000000000002','work','done',4,'Done','terminal',NULL,'[]',false,NULL),
    ('d6400000-0000-4000-8000-000000000006','local','d6000000-0000-4000-8000-000000000002','work','canceled',5,'Canceled','terminal',NULL,'[]',false,NULL);
COMMIT;
