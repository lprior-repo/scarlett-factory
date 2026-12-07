# Verbatim SQL from decision-action-fixtures.sql. Usage: . sql/decision-action-fixtures.sh; decision_action_fixtures_sql | psql ...
decision_action_fixtures_sql() {
  cat <<'SQL'
-- Disposable local-only fixtures for replay-factory-decision-actions.sh.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DROP TRIGGER IF EXISTS parity_hold_decision_dispatch ON factory_deferred_decisions;
DROP FUNCTION IF EXISTS parity_hold_decision_dispatch();
DELETE FROM audit_events WHERE metadata::jsonb->>'decisionId' LIKE '78100000-0000-4000-8000-%';
DELETE FROM factory_attention_receipts WHERE source_id LIKE '78100000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-decision-action-%';
DELETE FROM factory_board_items WHERE id::text LIKE '78200000-0000-4000-8000-%';
DELETE FROM factory_work_items WHERE id::text LIKE '78300000-0000-4000-8000-%';

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
VALUES
 ('78300000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001','Approve proposal card',1,'2026-01-01','2026-01-01'),
 ('78300000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','Retry card',1,'2026-01-01','2026-01-01'),
 ('78300000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','Stale retry card',1,'2026-01-01','2026-01-01'),
 ('78300000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','Rollback fault card',1,'2026-01-01','2026-01-01');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
 sessions, revision, created_by, autonomy_armed_at, created_at, updated_at, changed_at)
VALUES
 ('78200000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001','78300000-0000-4000-8000-000000000001','work','["planning"]','[]','{}',4,'local',NULL,'2026-01-01','2026-01-01','2099-01-01'),
 ('78200000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','78300000-0000-4000-8000-000000000002','work','["planning"]','[{"stage":"planning","enteredAt":"2026-01-01T00:00:00.000Z"}]','{}',4,'local',NULL,'2026-01-01','2026-01-01','2026-01-01'),
 ('78200000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','78300000-0000-4000-8000-000000000003','work','["planning","execute"]','[{"stage":"planning","enteredAt":"2026-01-01T00:00:00.000Z","exitedAt":"2026-01-02T00:00:00.000Z"},{"stage":"execute","enteredAt":"2026-01-03T00:00:00.000Z"}]','{}',4,'local',NULL,'2026-01-01','2026-01-03','2026-01-03'),
 ('78200000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','78300000-0000-4000-8000-000000000004','work','["planning"]','[]','{}',4,'local',NULL,'2026-01-01','2026-01-01','2099-01-01');

INSERT INTO factory_deferred_decisions (
 id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
 decision, status, attempts, failure_occurrence, delivery_generation, available_at, lease_owner,
 lease_expires_at, last_error, failure_code, completed_at, created_at, updated_at
)
VALUES
 ('78100000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001','parity-decision-action-approve','78200000-0000-4000-8000-000000000001','parity-decision-action-approve','[]','{"type":"invokeSkill","role":"plan","skillName":"factory-plan"}','proposed',4,0,2,'2099-01-01',NULL,NULL,NULL,NULL,NULL,'2026-01-01','2026-01-01'),
 ('78100000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','parity-decision-action-retry','78200000-0000-4000-8000-000000000002','parity-decision-action-retry','[]','{"type":"invokeSkill","role":"plan","skillName":"factory-plan"}','failed',5,3,7,'2026-01-01','old-owner','2099-01-01','synthetic failure','run_failed','2026-01-02','2026-01-01','2026-01-01'),
 ('78100000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','parity-decision-action-nonretryable',NULL,'parity-decision-action-nonretryable','[]','{"type":"sendMessage","role":"planning"}','failed',2,1,4,'2026-01-01','old-owner','2099-01-01','terminal failure','unsupported_provider_item',NULL,'2026-01-01','2026-01-01'),
 ('78100000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','parity-decision-action-stale','78200000-0000-4000-8000-000000000003','parity-decision-action-stale','[]','{"type":"invokeSkill","role":"plan","skillName":"factory-plan"}','failed',2,1,4,'2026-01-01','old-owner','2099-01-01','stale failure','run_failed',NULL,'2026-01-02','2026-01-02'),
 ('78100000-0000-4000-8000-000000000005','other-org','a1000000-0000-4000-8000-000000000001','parity-decision-action-foreign',NULL,'parity-decision-action-foreign','[]','{"type":"sendMessage"}','failed',1,1,1,'2026-01-01',NULL,NULL,NULL,'run_failed',NULL,'2026-01-01','2026-01-01'),
 ('78100000-0000-4000-8000-000000000006','local','a1000000-0000-4000-8000-000000000001','parity-decision-action-rollback','78200000-0000-4000-8000-000000000004','parity-decision-action-rollback','[]','{"type":"invokeSkill","role":"plan","skillName":"factory-plan"}','proposed',3,0,1,'2099-01-01',NULL,NULL,NULL,NULL,NULL,'2026-01-01','2026-01-01'),
 ('78100000-0000-4000-8000-000000000007','local','a1000000-0000-4000-8000-000000000001','parity-decision-action-missing-card','78200000-0000-4000-8000-000000000099','parity-decision-action-missing-card','[]','{"type":"invokeSkill","role":"plan","skillName":"factory-plan"}','failed',1,1,2,'2026-01-01','old-owner','2099-01-01','missing card','run_failed',NULL,'2026-01-02','2026-01-02'),
 ('78100000-0000-4000-8000-000000000008','local','a1000000-0000-4000-8000-000000000001','parity-decision-action-siblings','78200000-0000-4000-8000-000000000003','parity-decision-action-covered','[]','{"type":"invokeSkill","role":"plan","skillName":"factory-plan"}','failed',2,1,4,'2026-01-01','old-owner','2099-01-01','retryable failure','run_failed','2026-01-03','2026-01-02','2026-01-02'),
 ('78100000-0000-4000-8000-000000000009','local','a1000000-0000-4000-8000-000000000001','parity-decision-action-siblings','78200000-0000-4000-8000-000000000003','parity-decision-action-sibling-transition','[]','{"type":"transition","board":"work","stage":"execute"}','succeeded',1,0,0,'2026-01-01',NULL,NULL,NULL,NULL,'2026-01-03','2026-01-02','2026-01-03'),
 ('78100000-0000-4000-8000-000000000010','local','a1000000-0000-4000-8000-000000000001','parity-decision-action-unlinked',NULL,'parity-decision-action-unlinked','[]','{"type":"sendMessage"}','proposed',1,0,0,'2099-01-01',NULL,NULL,NULL,NULL,NULL,'2026-01-01','2026-01-01');

-- The proposal receipts for both viewers are cleared; the next occurrence is untouched.
INSERT INTO factory_attention_receipts (id, org_id, factory_project_id, user_id, kind, source_id, occurrence, state, read_at, created_at, updated_at)
VALUES
 ('78400000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001','local','automation-proposed','78100000-0000-4000-8000-000000000001',0,'read','2026-01-01','2026-01-01','2026-01-01'),
 ('78400000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','other-user','automation-proposed','78100000-0000-4000-8000-000000000001',0,'read','2026-01-01','2026-01-01','2026-01-01'),
 ('78400000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','local','automation-failed','78100000-0000-4000-8000-000000000002',3,'read','2026-01-01','2026-01-01','2026-01-01'),
 ('78400000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','local','automation-failed','78100000-0000-4000-8000-000000000002',2,'read','2026-01-01','2026-01-01','2026-01-01'),
 ('78400000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000001','local','automation-proposed','78100000-0000-4000-8000-000000000006',0,'read','2026-01-01','2026-01-01','2026-01-01'),
 ('78400000-0000-4000-8000-000000000006','local','a1000000-0000-4000-8000-000000000001','local','automation-proposed','78100000-0000-4000-8000-000000000001',1,'read','2026-01-01','2026-01-01','2026-01-01');

-- Original startup enables a dispatcher. Refuse only its claim transition for this namespace,
-- so route writes can be observed but no fixture action is executed. Any claim attempt aborts.
CREATE FUNCTION parity_hold_decision_dispatch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF OLD.id::text LIKE '78100000-0000-4000-8000-%' AND NEW.status = 'leased' THEN
    RAISE EXCEPTION 'decision-action parity fixture blocks dispatcher claims';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER parity_hold_decision_dispatch BEFORE UPDATE ON factory_deferred_decisions
  FOR EACH ROW EXECUTE FUNCTION parity_hold_decision_dispatch();
COMMIT;
SQL
}
