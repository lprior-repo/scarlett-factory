# Verbatim SQL from attention-get-fixtures.sql. Usage: . sql/attention-get-fixtures.sh; attention_get_fixtures_sql | psql ...
attention_get_fixtures_sql() {
  cat <<'SQL'
-- Populated fixture for GET /web/factory/projects/:id/attention (replayed, read-only GET).
-- Project P1 (local org) and P2 (other org, foreign project). Receipts for local/local and other-user.
\set ON_ERROR_STOP 1
BEGIN;
DELETE FROM factory_attention_receipts WHERE factory_project_id IN ('a2000000-0000-4000-8000-0000000000a1','a2000000-0000-4000-8000-0000000000b2');
DELETE FROM factory_deferred_decisions WHERE factory_project_id IN ('a2000000-0000-4000-8000-0000000000a1','a2000000-0000-4000-8000-0000000000b2');
DELETE FROM factory_board_items WHERE factory_project_id IN ('a2000000-0000-4000-8000-0000000000a1','a2000000-0000-4000-8000-0000000000b2');
DELETE FROM factory_work_items WHERE factory_project_id IN ('a2000000-0000-4000-8000-0000000000a1','a2000000-0000-4000-8000-0000000000b2');
DELETE FROM factory_projects WHERE id IN ('a2000000-0000-4000-8000-0000000000a1','a2000000-0000-4000-8000-0000000000b2','a2000000-0000-4000-8000-0000000000c3');
INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at) VALUES
 ('a2000000-0000-4000-8000-0000000000a1', 'local', 'local', 'Attention populated', '2026-02-01', '2026-02-01', '2026-02-01'),
 ('a2000000-0000-4000-8000-0000000000b2', 'other', 'local', 'Foreign project', '2026-02-01', '2026-02-01', '2026-02-01'),
 ('a2000000-0000-4000-8000-0000000000c3', 'local', 'local', 'Empty project', '2026-02-01', '2026-02-01', '2026-02-01');
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES
 ('a3000000-0000-4000-8000-000000000001', 'local', 'a2000000-0000-4000-8000-0000000000a1', 'Alpha 😀 café', '2026-02-01', '2026-02-01'),
 ('a3000000-0000-4000-8000-000000000002', 'local', 'a2000000-0000-4000-8000-0000000000a1', 'Beta Straße', '2026-02-01', '2026-02-01'),
 ('a3000000-0000-4000-8000-000000000003', 'local', 'a2000000-0000-4000-8000-0000000000a1', 'Gamma', '2026-02-01', '2026-02-01'),
 ('a3000000-0000-4000-8000-000000000004', 'local', 'a2000000-0000-4000-8000-0000000000a1', 'Delta parked', '2026-02-01', '2026-02-01'),
 ('a3000000-0000-4000-8000-0000000000b2', 'other', 'a2000000-0000-4000-8000-0000000000b2', 'Foreign item', '2026-02-01', '2026-02-01');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES
 ('a4000000-0000-4000-8000-000000000001', 'local', 'a2000000-0000-4000-8000-0000000000a1', 'a3000000-0000-4000-8000-000000000001', 'work', '["intake"]'::jsonb, '[]'::jsonb, '{}'::jsonb, 'local', '2026-02-01', '2026-02-01'),
 ('a4000000-0000-4000-8000-000000000002', 'local', 'a2000000-0000-4000-8000-0000000000a1', 'a3000000-0000-4000-8000-000000000002', 'work', '["intake"]'::jsonb, '[]'::jsonb, '{}'::jsonb, 'local', '2026-02-01', '2026-02-01'),
 ('a4000000-0000-4000-8000-000000000003', 'local', 'a2000000-0000-4000-8000-0000000000a1', 'a3000000-0000-4000-8000-000000000003', 'work', '["intake"]'::jsonb, '[]'::jsonb, '{}'::jsonb, 'local', '2026-02-01', '2026-02-01'),
 ('a4000000-0000-4000-8000-000000000004', 'local', 'a2000000-0000-4000-8000-0000000000a1', 'a3000000-0000-4000-8000-000000000004', 'work', '["intake"]'::jsonb, '[]'::jsonb, '{"work":{"sessionId":"sess-1","threadId":"thr-1"},"plan":{"sessionId":"sess-2","threadId":"thr-2"}}'::jsonb, 'local', '2026-02-01', '2026-02-01'),
 ('a4000000-0000-4000-8000-0000000000b2', 'other', 'a2000000-0000-4000-8000-0000000000b2', 'a3000000-0000-4000-8000-0000000000b2', 'work', '["intake"]'::jsonb, '[]'::jsonb, '{}'::jsonb, 'local', '2026-02-01', '2026-02-01');
-- Decisions. failed: F1 (occ 1, completed 02-10 10:00 = tie with P-a updated 02-10 10:00), F2 (occ 0, completed null -> updated_at), F3 (no work item, occ 2), F-other (foreign org).
-- proposed: PA (tie), PB (no work item, stage with ß), PC (older). agent-waiting comes from live sessions, not this table.
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain, actor, decision, status, attempts, failure_occurrence, available_at, last_error, failure_code, completed_at, created_at, updated_at) VALUES
 ('a5000000-0000-4000-8000-0000000000f1','local','a2000000-0000-4000-8000-0000000000a1','eval-f1','a3000000-0000-4000-8000-000000000001','idem-f1','[]',NULL,'{"type":"invokeSkill","role":"work","skillName":"factory-plan"}','failed',2,1,'2026-02-10','boom: alpha ß 😀','session_unavailable','2026-02-10 10:00+00','2026-02-10','2026-02-10 10:00+00'),
 ('a5000000-0000-4000-8000-0000000000f2','local','a2000000-0000-4000-8000-0000000000a1','eval-f2','a3000000-0000-4000-8000-000000000002','idem-f2','[]',NULL,'{"type":"invokeSkill","role":"review"}','failed',1,0,'2026-02-09',NULL,'run_overdue',NULL,'2026-02-09','2026-02-09 09:00+00'),
 ('a5000000-0000-4000-8000-0000000000f3','local','a2000000-0000-4000-8000-0000000000a1','eval-f3',NULL,'idem-f3','[]',NULL,'{"type":"transition","stage":"review"}','failed',3,2,'2026-02-11',NULL,'notification_delivery_failed','2026-02-11 00:00+00','2026-02-11','2026-02-11 00:00+00'),
 ('a5000000-0000-4000-8000-0000000000e1','other','a2000000-0000-4000-8000-0000000000b2','eval-fo','a3000000-0000-4000-8000-0000000000b2','idem-fo','[]',NULL,'{"type":"invokeSkill","role":"work"}','failed',1,0,'2026-02-10',NULL,'run_incomplete','2026-02-12 00:00+00','2026-02-12','2026-02-12 00:00+00'),
 ('a5000000-0000-4000-8000-0000000000a1','local','a2000000-0000-4000-8000-0000000000a1','eval-pa','a3000000-0000-4000-8000-000000000003','idem-pa','[]',NULL,'{"type":"invokeSkill","role":"plan"}','proposed',0,0,'2026-02-10',NULL,NULL,NULL,'2026-02-10','2026-02-10 10:00+00'),
 ('a5000000-0000-4000-8000-0000000000a2','local','a2000000-0000-4000-8000-0000000000a1','eval-pb',NULL,'idem-pb','[]',NULL,'{"type":"transition","stage":"Ship ß"}','proposed',0,0,'2026-02-12',NULL,NULL,NULL,'2026-02-12','2026-02-12 00:00+00'),
 ('a5000000-0000-4000-8000-0000000000a3','local','a2000000-0000-4000-8000-0000000000a1','eval-pc','a3000000-0000-4000-8000-000000000001','idem-pc','[]',NULL,'{"type":"invokeSkill","role":"review"}','proposed',0,0,'2026-02-01',NULL,NULL,NULL,'2026-02-01','2026-02-01 00:00+00');
-- Receipts. local/local: F1 read; F2 archived; F3 read; PC archived. other-user: PA read + F2 archived (must not leak). other org: F1 archived (must not leak).
-- agent-waiting receipt: sess-1 read (occurrence = suspendedAt ms, set in live-sessions.json).
INSERT INTO factory_attention_receipts (id, org_id, factory_project_id, user_id, kind, source_id, occurrence, state, read_at, archived_at, created_at, updated_at) VALUES
 ('a6000000-0000-4000-8000-000000000001','local','a2000000-0000-4000-8000-0000000000a1','local','automation-failed','a5000000-0000-4000-8000-0000000000f1',1,'read','2026-02-12',NULL,'2026-02-12','2026-02-12'),
 ('a6000000-0000-4000-8000-000000000002','local','a2000000-0000-4000-8000-0000000000a1','local','automation-failed','a5000000-0000-4000-8000-0000000000f2',0,'archived','2026-02-12','2026-02-12','2026-02-12','2026-02-12'),
 ('a6000000-0000-4000-8000-000000000003','local','a2000000-0000-4000-8000-0000000000a1','local','automation-failed','a5000000-0000-4000-8000-0000000000f3',2,'read','2026-02-12',NULL,'2026-02-12','2026-02-12'),
 ('a6000000-0000-4000-8000-000000000004','local','a2000000-0000-4000-8000-0000000000a1','local','automation-proposed','a5000000-0000-4000-8000-0000000000a3',0,'archived','2026-02-12','2026-02-12','2026-02-12','2026-02-12'),
 ('a6000000-0000-4000-8000-000000000005','local','a2000000-0000-4000-8000-0000000000a1','other-user','automation-proposed','a5000000-0000-4000-8000-0000000000a1',0,'read','2026-02-12',NULL,'2026-02-12','2026-02-12'),
 ('a6000000-0000-4000-8000-000000000006','local','a2000000-0000-4000-8000-0000000000a1','other-user','automation-failed','a5000000-0000-4000-8000-0000000000f2',0,'archived','2026-02-12','2026-02-12','2026-02-12','2026-02-12'),
 ('a6000000-0000-4000-8000-000000000007','other','a2000000-0000-4000-8000-0000000000a1','local','automation-failed','a5000000-0000-4000-8000-0000000000f1',1,'archived','2026-02-12','2026-02-12','2026-02-12','2026-02-12'),
 ('a6000000-0000-4000-8000-000000000008','local','a2000000-0000-4000-8000-0000000000a1','local','agent-waiting','sess-1',1770973200000,'read','2026-02-12',NULL,'2026-02-12','2026-02-12');
COMMIT;
SQL
}
