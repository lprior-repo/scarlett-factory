# Verbatim SQL from automation-run-fixtures.sql. Usage: . sql/automation-run-fixtures.sh; automation_run_fixtures_sql | psql ...
automation_run_fixtures_sql() {
  cat <<'SQL'
-- Deterministic project, cards, and claim guard for automation-run HTTP parity.
-- Run only in the explicitly disposable loopback database after schema migration.
BEGIN;
DO $$ BEGIN
  IF current_database() <> 'scarlett_rust_parity' OR
     to_regclass('factory_projects') IS NULL OR to_regclass('factory_work_items') IS NULL
     OR to_regclass('factory_board_items') IS NULL OR to_regclass('factory_deferred_decisions') IS NULL
     OR to_regclass('factory_rule_ingress') IS NULL OR to_regclass('audit_events') IS NULL THEN
    RAISE EXCEPTION 'automation-run parity requires the migrated Factory schema';
  END IF;
END $$;
-- Legacy work_items (Cards.findOne) is created by other labs and dropped in the shared DB; provision the same shape idempotently.
CREATE TABLE IF NOT EXISTS work_items (
    id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
    board text, external_source json, source_key text, claim_key text,
    parent_work_item_id text, title text NOT NULL, description text,
    stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL,
    metadata json, triage_type text, autonomy_armed_at timestamptz,
    plans_preapproved_at timestamptz, accepted_at timestamptz,
    comment_count integer NOT NULL DEFAULT 0, feed_activity_at timestamptz,
    revision integer NOT NULL DEFAULT 1, created_by text NOT NULL,
    created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS work_items_project_source_key_unique
    ON work_items (factory_project_id, source_key);
CREATE UNIQUE INDEX IF NOT EXISTS work_items_org_claim_key_unique
    ON work_items (org_id, claim_key);
DROP TRIGGER IF EXISTS parity_hold_automation_run_claim ON factory_deferred_decisions;
DROP FUNCTION IF EXISTS parity_hold_automation_run_claim();
DELETE FROM audit_events WHERE metadata::jsonb->>'requestId' LIKE '8b000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (SELECT id::text FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%');
DELETE FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_board_items WHERE id::text LIKE '8c000000-0000-4000-8000-%';
DELETE FROM factory_work_items WHERE id::text LIKE '8d000000-0000-4000-8000-%';
DELETE FROM factory_board_items WHERE id::text LIKE '8d000000-0000-4000-8000-%';
DELETE FROM work_items WHERE id::text LIKE '8d000000-0000-4000-8000-%';
DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = '@PROJECT@' AND board_key = 'oracle';
DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id = '@PROJECT@' AND board_key = 'oracle';
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
VALUES
 ('8d000000-0000-4000-8000-000000000001','local','@PROJECT@','Automation run primary',1,now(),now()),
 ('8d000000-0000-4000-8000-000000000002','local','@PROJECT@','Automation run collision',1,now(),now()),
 ('8d000000-0000-4000-8000-000000000003','local','@PROJECT2@','Automation run scoped request',1,now(),now()),
 ('8d000000-0000-4000-8000-000000000004','local','@PROJECT@','Automation run unseated board',1,now(),now());
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, revision, created_by, created_at, updated_at, changed_at)
VALUES
 ('8c000000-0000-4000-8000-000000000001','local','@PROJECT@','8d000000-0000-4000-8000-000000000001','work','["planning"]','[]','{}',2,'local',now(),now(),now()),
 ('8c000000-0000-4000-8000-000000000002','local','@PROJECT@','8d000000-0000-4000-8000-000000000002','work','["planning"]','[]','{}',2,'local',now(),now(),now()),
 ('8c000000-0000-4000-8000-000000000003','local','@PROJECT2@','8d000000-0000-4000-8000-000000000003','work','["planning"]','[]','{}',2,'local',now(),now(),now()),
 ('8c000000-0000-4000-8000-000000000004','local','@PROJECT@','8d000000-0000-4000-8000-000000000004','oracle','["planning"]','[]','{}',2,'local',now(),now(),now());
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, revision, created_by, created_at, updated_at, changed_at)
VALUES
 ('8c000000-0000-4000-8000-000000000005','local','@PROJECT@','8d000000-0000-4000-8000-000000000005','work','["planning"]','[]','{}',2,'local',now(),now(),now());
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('8e000000-0000-4000-8000-000000000001','local','@PROJECT@','oracle','Automation run oracle',0,1,'local',now(),'local',now());
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES
 ('8e000000-0000-4000-8000-000000000002','local','@PROJECT@','oracle','oracle-todo',0,'Oracle to do','resting',NULL,'["oracle-doing"]',false,NULL),
 ('8e000000-0000-4000-8000-000000000003','local','@PROJECT@','oracle','oracle-doing',1,'Oracle doing','working','{"context":"oracle-role"}','["oracle-done"]',false,NULL),
 ('8e000000-0000-4000-8000-000000000004','local','@PROJECT@','oracle','oracle-done',2,'Oracle done','terminal',NULL,'[]',false,NULL);
INSERT INTO work_items (id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id, title, description, stages, stage_history, sessions, metadata, triage_type, revision, created_by, created_at, updated_at)
VALUES ('8d000000-0000-4000-8000-000000000006','local','@PROJECT@','oracle',NULL,NULL,NULL,'Automation run legacy only',NULL,'["planning"]','[]','{}','{}',NULL,2,'local','2026-01-10T00:00:00Z','2026-01-10T00:00:00Z'),
 ('8d000000-0000-4000-8000-000000000007','local','@PROJECT2@','oracle',NULL,NULL,NULL,'Automation run legacy in second project',NULL,'["planning"]','[]','{}','{}',NULL,2,'local','2026-01-10T00:00:00Z','2026-01-10T00:00:00Z');
-- The legacy-only card is copied on lookup only while the work-item split is pending; clear the shared marker.
DO $$ BEGIN
  IF to_regclass('factory_work_item_split_state') IS NOT NULL THEN
    DELETE FROM factory_work_item_split_state WHERE id='work_item_split';
  END IF;
END $$;
CREATE FUNCTION parity_hold_automation_run_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF OLD.idempotency_key LIKE 'external-orchestrator:8b000000-0000-4000-8000-%' AND NEW.status='leased' THEN
    RETURN NULL;
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER parity_hold_automation_run_claim BEFORE UPDATE ON factory_deferred_decisions
  FOR EACH ROW EXECUTE FUNCTION parity_hold_automation_run_claim();
COMMIT;
SQL
}

# Removes parity projects by name with their dependent rows; runs before project creation and on exit.
automation_run_cleanup_sql() {
  cat <<'SQL'
BEGIN;
DROP TRIGGER IF EXISTS parity_hold_automation_run_claim ON factory_deferred_decisions;
DROP FUNCTION IF EXISTS parity_hold_automation_run_claim();
DROP TRIGGER IF EXISTS parity_abort_automation_enqueue ON factory_deferred_decisions;
DROP FUNCTION IF EXISTS parity_abort_automation_enqueue();
DELETE FROM audit_events WHERE metadata::jsonb->>'requestId' LIKE '8b000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (SELECT id::text FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%');
DELETE FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_board_items WHERE id::text LIKE '8c000000-0000-4000-8000-%';
DELETE FROM factory_work_items WHERE id::text LIKE '8d000000-0000-4000-8000-%';
DELETE FROM factory_board_items WHERE id::text LIKE '8d000000-0000-4000-8000-%';
DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id IN (SELECT id::text FROM factory_projects WHERE org_id = 'local' AND name IN ('Automation run parity','Automation run second project'));
DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id IN (SELECT id::text FROM factory_projects WHERE org_id = 'local' AND name IN ('Automation run parity','Automation run second project'));
DELETE FROM factory_intake_route_locks WHERE org_id = 'local' AND factory_project_id IN (SELECT id::text FROM factory_projects WHERE org_id = 'local' AND name IN ('Automation run parity','Automation run second project'));
DELETE FROM factory_board_definition_versions WHERE org_id = 'local' AND factory_project_id IN (SELECT id::text FROM factory_projects WHERE org_id = 'local' AND name IN ('Automation run parity','Automation run second project'));
DELETE FROM factory_projects WHERE org_id = 'local' AND name IN ('Automation run parity','Automation run second project');
COMMIT;
SQL
}
