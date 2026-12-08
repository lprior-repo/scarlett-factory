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
DROP TRIGGER IF EXISTS parity_hold_automation_run_claim ON factory_deferred_decisions;
DROP FUNCTION IF EXISTS parity_hold_automation_run_claim();
DELETE FROM audit_events WHERE metadata::jsonb->>'requestId' LIKE '8b000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (SELECT id::text FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%');
DELETE FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%';
DELETE FROM factory_board_items WHERE id::text LIKE '8c000000-0000-4000-8000-%';
DELETE FROM factory_work_items WHERE id::text LIKE '8d000000-0000-4000-8000-%';
DELETE FROM factory_projects WHERE id IN ('a1000000-0000-4000-8000-000000000091','a1000000-0000-4000-8000-000000000092');
INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
VALUES
 ('a1000000-0000-4000-8000-000000000091','local','local','Automation run parity',now(),now(),now()),
 ('a1000000-0000-4000-8000-000000000092','local','local','Automation run second project',now(),now(),now());
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
VALUES
 ('8d000000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000091','Automation run primary',1,now(),now()),
 ('8d000000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000091','Automation run collision',1,now(),now()),
 ('8d000000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000092','Automation run scoped request',1,now(),now()),
 ('8d000000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000091','Automation run unseated board',1,now(),now());
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, revision, created_by, created_at, updated_at, changed_at)
VALUES
 ('8c000000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000091','8d000000-0000-4000-8000-000000000001','work','["planning"]','[]','{}',2,'local',now(),now(),now()),
 ('8c000000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000091','8d000000-0000-4000-8000-000000000002','work','["planning"]','[]','{}',2,'local',now(),now(),now()),
 ('8c000000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000092','8d000000-0000-4000-8000-000000000003','work','["planning"]','[]','{}',2,'local',now(),now(),now()),
 ('8c000000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000091','8d000000-0000-4000-8000-000000000004','oracle','["planning"]','[]','{}',2,'local',now(),now(),now());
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
