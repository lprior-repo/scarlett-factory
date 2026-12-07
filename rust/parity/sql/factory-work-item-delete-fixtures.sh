# Verbatim SQL from factory-work-item-delete-fixtures.sql. Usage: . sql/factory-work-item-delete-fixtures.sh; factory_work_item_delete_fixtures_sql | psql ...
factory_work_item_delete_fixtures_sql() {
  cat <<'SQL'
-- Work-item DELETE cases for the warmed disposable parity database.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DELETE FROM factory_attention_receipts WHERE id::text LIKE 'd9f00000-%';
DELETE FROM factory_deferred_decisions WHERE id::text LIKE 'd8f00000-%';
DELETE FROM factory_rule_evaluations WHERE id::text LIKE 'd8f00000-%';
DELETE FROM factory_rule_ingress WHERE id::text LIKE 'd8f00000-%';
DELETE FROM factory_work_item_sources WHERE id::text LIKE 'd7f00000-%';
DELETE FROM factory_work_item_subscriptions WHERE id::text LIKE 'd7f00000-%';
DELETE FROM factory_work_item_split_locks WHERE id::text LIKE 'd6000000-%';
DELETE FROM factory_board_item_tombstones WHERE id::text LIKE 'd6000000-%';
DELETE FROM audit_events WHERE action = 'factory.work_item.deleted' AND targets->0->>'id' LIKE 'd6000000-%';
DELETE FROM factory_board_items WHERE id::text LIKE 'd6000000-%';
DELETE FROM factory_work_items WHERE id::text LIKE 'd5000000-%';

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES
 ('d5000000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001','Delete target','2026-07-01','2026-07-01'),
 ('d5000000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','Shared identity survivor','2026-07-01','2026-07-01'),
 ('d5000000-0000-4000-8000-000000000003','other-org','a1000000-0000-4000-8000-000000000001','Other tenant','2026-07-01','2026-07-01'),
 ('d5000000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000002','Other project','2026-07-01','2026-07-01');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
  sessions, revision, created_by, created_at, updated_at, changed_at)
VALUES ('d6000000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001',
 'd5000000-0000-4000-8000-000000000001','work','[]','[]','{}',1,'local','2026-07-01','2026-07-01','2026-07-01');

-- externalSourceOf strips `issue:` from the origin's external_id, producing the exact
-- cleanup key `Acme/Widget#42`; it does not use source_key from the row.
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider, integration_id,
 source_type, external_id, source_key, labels, metadata, role, synced_at, created_at, updated_at)
VALUES
 ('d7f00000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001','d5000000-0000-4000-8000-000000000001','github','github','issue','issue:Acme/Widget#42','wrong-stored-origin-key','[]','{}','origin','2026-07-01','2026-07-01','2026-07-01'),
 ('d7f00000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','d5000000-0000-4000-8000-000000000001','gitlab','gitlab','issue','issue:group/project#8','attached-key-must-not-be-purged','[]','{}','attached','2026-07-01','2026-07-01','2026-07-01'),
 ('d7f00000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000002','d5000000-0000-4000-8000-000000000004','github','github','issue','issue:Other/Project#9','other-project-key','[]','{}','origin','2026-07-01','2026-07-01','2026-07-01');

-- Shared ingress has two evaluations; one is referenced by a matching decision and
-- is purged, while the survivor evaluation keeps that ingress row alive. Unshared
-- ingress has only the matching evaluation and should disappear with it.
INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at)
VALUES
 ('d8f00000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001','shared-identity','{}','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','unshared-identity','{}','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000003','other-org','a1000000-0000-4000-8000-000000000001','foreign-org-identity','{}','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000002','foreign-project-identity','{}','2026-07-01');
INSERT INTO factory_rule_evaluations (id, ingress_id, created_at)
VALUES
 ('d8f00000-0000-4000-8000-000000000011','d8f00000-0000-4000-8000-000000000001','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000012','d8f00000-0000-4000-8000-000000000002','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000013','d8f00000-0000-4000-8000-000000000001','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000014','d8f00000-0000-4000-8000-000000000003','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000015','d8f00000-0000-4000-8000-000000000004','2026-07-01');
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id, source_key,
 idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, available_at, failure_code,
 created_at, updated_at)
VALUES
 ('d8f00000-0000-4000-8000-000000000021','local','a1000000-0000-4000-8000-000000000001','d8f00000-0000-4000-8000-000000000012','d6000000-0000-4000-8000-000000000001','Acme/Widget#42','parity-delete-source:origin-unshared','[]','{"type":"invokeSkill","role":"work","skillName":"fixture"}','failed',1,1,'2099-01-01','run_failed','2026-07-01','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000022','local','a1000000-0000-4000-8000-000000000001','d8f00000-0000-4000-8000-000000000011','d6000000-0000-4000-8000-000000000001','Acme/Widget#42','parity-delete-source:origin-shared','[]','{"type":"invokeSkill","role":"work","skillName":"fixture"}','failed',1,1,'2099-01-01','run_failed','2026-07-01','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000023','local','a1000000-0000-4000-8000-000000000001','d8f00000-0000-4000-8000-000000000013','d6000000-0000-4000-8000-000000000001','group/project#8','parity-delete-source:attached','[]','{"type":"invokeSkill","role":"work","skillName":"fixture"}','failed',1,1,'2099-01-01','run_failed','2026-07-01','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000024','other-org','a1000000-0000-4000-8000-000000000001','d8f00000-0000-4000-8000-000000000014','d5000000-0000-4000-8000-000000000003','Acme/Widget#42','parity-delete-source:foreign-org','[]','{"type":"invokeSkill","role":"work","skillName":"fixture"}','failed',1,1,'2099-01-01','run_failed','2026-07-01','2026-07-01'),
 ('d8f00000-0000-4000-8000-000000000025','local','a1000000-0000-4000-8000-000000000002','d8f00000-0000-4000-8000-000000000015','d5000000-0000-4000-8000-000000000004','Acme/Widget#42','parity-delete-source:foreign-project','[]','{"type":"invokeSkill","role":"work","skillName":"fixture"}','failed',1,1,'2099-01-01','run_failed','2026-07-01','2026-07-01');
INSERT INTO factory_attention_receipts (id, org_id, factory_project_id, user_id, kind, source_id, occurrence,
 state, read_at, archived_at, created_at, updated_at)
VALUES
 ('d9f00000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001','local','automation-failed','d8f00000-0000-4000-8000-000000000021',1,'read','2026-07-01',NULL,'2026-07-01','2026-07-01'),
 ('d9f00000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','local','automation-failed','d8f00000-0000-4000-8000-000000000022',1,'read','2026-07-01',NULL,'2026-07-01','2026-07-01'),
 ('d9f00000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','local','automation-proposed','d8f00000-0000-4000-8000-000000000023',0,'read','2026-07-01',NULL,'2026-07-01','2026-07-01'),
 ('d9f00000-0000-4000-8000-000000000004','other-org','a1000000-0000-4000-8000-000000000001','local','automation-failed','d8f00000-0000-4000-8000-000000000024',1,'read','2026-07-01',NULL,'2026-07-01','2026-07-01'),
 ('d9f00000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000002','local','automation-failed','d8f00000-0000-4000-8000-000000000025',1,'read','2026-07-01',NULL,'2026-07-01','2026-07-01'),
 ('d9f00000-0000-4000-8000-000000000006','local','a1000000-0000-4000-8000-000000000001','local','automation-proposed','d8f00000-0000-4000-8000-000000000021',0,'read','2026-07-01',NULL,'2026-07-01','2026-07-01');

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, parent_work_item_id, revision, created_at, updated_at)
VALUES ('d5000000-0000-4000-8000-000000000011','local','a1000000-0000-4000-8000-000000000001','Delete candidate',NULL,1,'2026-01-04','2026-01-04'),
 ('d5000000-0000-4000-8000-000000000012','local','a1000000-0000-4000-8000-000000000001','Child candidate','d5000000-0000-4000-8000-000000000011',1,'2026-01-05','2026-01-05'),
 ('d5000000-0000-4000-8000-000000000013','other-org','a1000000-0000-4000-8000-000000000001','Other tenant card',NULL,1,'2026-01-05','2026-01-05'),
 ('d5000000-0000-4000-8000-000000000014','local','a1000000-0000-4000-8000-0000000000ff','Unserved project card',NULL,1,'2026-01-05','2026-01-05'),
 ('d5000000-0000-4000-8000-000000000015','local','a1000000-0000-4000-8000-000000000002','Sibling project child',NULL,1,'2026-01-05','2026-01-05');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, parent_board_item_id, board, stages, stage_history, sessions, revision, created_by, created_at, updated_at, changed_at)
SELECT replace(id::text,'d5000000-','d6000000-')::uuid, org_id, factory_project_id, id::text,
 CASE WHEN right(id::text, 2) IN ('12','15') THEN 'd6000000-0000-4000-8000-000000000011' END,
 'work','["planning"]','[]','{}',4,'local',created_at,updated_at,updated_at
FROM factory_work_items WHERE id::text LIKE 'd5000000-0000-4000-8000-00000000001%';
INSERT INTO factory_work_item_subscriptions (id, org_id, factory_project_id, work_item_id, session_id, thread_id, resource_id, user_id, reason, created_at)
VALUES ('d7f00000-0000-4000-8000-000000000011','local','a1000000-0000-4000-8000-000000000001','d6000000-0000-4000-8000-000000000011','session-delete','thread-delete','resource-delete','local','manual','2026-01-04'),
 ('d7f00000-0000-4000-8000-000000000012','local','a1000000-0000-4000-8000-000000000001','d5000000-0000-4000-8000-000000000011','session-other','thread-other','resource-other','local','manual','2026-01-04');
INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at)
VALUES ('d6f00000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001','delete-fixture-initial','2026-01-05'),
 ('d6f00000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000002','delete-other-initial','2026-01-05')
ON CONFLICT (org_id,factory_project_id) DO UPDATE SET version=excluded.version, updated_at=excluded.updated_at;
COMMIT;
SQL
}
