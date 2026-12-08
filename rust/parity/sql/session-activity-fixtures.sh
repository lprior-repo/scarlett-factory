# Verbatim SQL from session-activity-fixtures.sql. Usage: . sql/session-activity-fixtures.sh; session_activity_fixtures_sql | psql ...
session_activity_fixtures_sql() {
  sed "s|\${SCARLETT_PARITY_DB:-scarlett_rust_parity}|${SCARLETT_PARITY_DB:-scarlett_rust_parity}|g" <<'SQL'
-- Synthetic local cold GET /web/factory/projects/:id/session-activity fixtures.
-- Load only after project-storage-fixtures.sql and session-rows-fixtures.sql in the
-- disposable parity database.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DO $$
BEGIN
  IF current_database() <> '${SCARLETT_PARITY_DB:-scarlett_rust_parity}'
     OR NOT EXISTS (SELECT 1 FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000012')
     OR NOT EXISTS (SELECT 1 FROM factory_project_repositories WHERE id = 'e1000000-0000-4000-8000-000000000014') THEN
    RAISE EXCEPTION 'load project-storage-fixtures.sql and session-rows-fixtures.sql first';
  END IF;
END $$;

-- Remove only these fixtures, so unrelated replay state in project Q is preserved.
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-session-activity-%';
DELETE FROM source_control_sessions WHERE id BETWEEN '76300000-0000-4000-8000-000000000001' AND '76300000-0000-4000-8000-000000000013';
DELETE FROM factory_board_items WHERE id BETWEEN '76200000-0000-4000-8000-000000000001' AND '76200000-0000-4000-8000-000000000012';
DELETE FROM factory_work_items WHERE id BETWEEN '76100000-0000-4000-8000-000000000001' AND '76100000-0000-4000-8000-000000000012';

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('76100000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       CASE WHEN n = 10 THEN 'other-org' ELSE 'local' END,
       'a1000000-0000-4000-8000-000000000012', 'Activity fixture ' || n,
       '2026-03-02T00:00:00Z', '2026-03-02T00:00:00Z'
FROM generate_series(1, 12) AS n;

-- One Work card per case. 7 deliberately references two source-control sessions;
-- 12 has an empty sessions map so its eligible-looking source-control row is unattached.
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
    stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
SELECT ('76200000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       CASE WHEN n = 10 THEN 'other-org' ELSE 'local' END,
       'a1000000-0000-4000-8000-000000000012',
       '76100000-0000-4000-8000-' || lpad(n::text, 12, '0'), 'work', '["planning"]', '[]'::jsonb,
       CASE n
         WHEN 7 THEN '{"planning":{"sessionId":"scarlett-activity-duplicate-a","threadId":"scarlett-activity-duplicate-a"},"execute":{"sessionId":"scarlett-activity-duplicate-b","threadId":"scarlett-activity-duplicate-b"}}'::jsonb
         WHEN 8 THEN '{"planning":{"sessionId":"scarlett-activity-private-peer","threadId":"scarlett-activity-private-peer"}}'::jsonb
         WHEN 9 THEN '{"planning":{"sessionId":"scarlett-activity-person","threadId":"scarlett-activity-person"}}'::jsonb
         WHEN 10 THEN '{"planning":{"sessionId":"scarlett-activity-other-org","threadId":"scarlett-activity-other-org"}}'::jsonb
         WHEN 11 THEN '{"planning":{"sessionId":"scarlett-activity-other-project","threadId":"scarlett-activity-other-project"}}'::jsonb
         WHEN 12 THEN '{}'::jsonb
         ELSE jsonb_build_object('planning', jsonb_build_object(
           'sessionId', 'scarlett-activity-' || n, 'threadId', 'scarlett-activity-' || n))
       END,
       '{}'::jsonb, 1, 'local', '2026-03-02T00:00:00Z', '2026-03-02T00:00:00Z', '2026-03-02T00:00:00Z'
FROM generate_series(1, 12) AS n;

INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id,
    org_id, user_id, branch, base_branch, title, visibility, created_at, updated_at)
VALUES
 ('76300000-0000-4000-8000-000000000001','scarlett-activity-1','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:a1000000-0000-4000-8000-000000000012','factory/activity-idle','main','Idle terminal','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000002','scarlett-activity-2','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:a1000000-0000-4000-8000-000000000012','factory/activity-failed','main','Failed waiting','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000003','scarlett-activity-3','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:a1000000-0000-4000-8000-000000000012','factory/activity-proposal','main','Proposal waiting','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000004','scarlett-activity-4','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:a1000000-0000-4000-8000-000000000012','factory/activity-pending','main','Pending hides failure','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000005','scarlett-activity-5','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:a1000000-0000-4000-8000-000000000012','factory/activity-leased','main','Leased hides proposal','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000006','scarlett-activity-6','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:a1000000-0000-4000-8000-000000000012','factory/activity-settled','main','Settled decision ignored','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000007','scarlett-activity-duplicate-a','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:a1000000-0000-4000-8000-000000000012','factory/activity-duplicate-a','main','Duplicate A','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000008','scarlett-activity-duplicate-b','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:a1000000-0000-4000-8000-000000000012','factory/activity-duplicate-b','main','Duplicate B','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000009','scarlett-activity-private-peer','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','factory/private-peer','main','Private peer','private','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000010','scarlett-activity-person','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','user/activity-person','main','Person branch','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000011','scarlett-activity-other-org','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','other-org','factory-project:a1000000-0000-4000-8000-000000000012','factory/other-org','main','Other org','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000012','scarlett-activity-other-project','e1000000-0000-4000-8000-000000000011','a1000000-0000-4000-8000-000000000011','local','factory-project:a1000000-0000-4000-8000-000000000011','factory/other-project','main','Other project','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76300000-0000-4000-8000-000000000013','scarlett-activity-unattached','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','factory-project:a1000000-0000-4000-8000-000000000012','factory/unattached','main','Unattached','org','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z');

-- Pending/leased rows are newer than the failures/proposal, by created_at.
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id,
    idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, failure_code,
    available_at, created_at, updated_at, completed_at)
VALUES
 ('76400000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000012','activity-1','76100000-0000-4000-8000-000000000001','parity-session-activity-1-idle','[]','{"type":"transition","board":"work","stage":"done"}','succeeded',0,0,NULL,'2026-03-02T00:00:00Z','2026-03-03T00:00:00Z','2026-03-03T00:00:00Z','2026-03-03T00:00:00Z'),
 ('76400000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000012','activity-2','76100000-0000-4000-8000-000000000002','parity-session-activity-2-failed','[]','{"type":"invokeSkill","role":"work","skillName":"factory-build"}','failed',1,1,'run_failed','2026-03-02T00:00:00Z','2026-03-03T00:00:00Z','2026-03-03T00:00:00Z',NULL),
 ('76400000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000012','activity-3','76100000-0000-4000-8000-000000000003','parity-session-activity-3-proposed','[]','{"type":"transition","board":"work","stage":"planning"}','proposed',0,0,NULL,'2099-01-01T00:00:00Z','2026-03-03T00:00:00Z','2026-03-03T00:00:00Z',NULL),
 ('76400000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000012','activity-4-old','76100000-0000-4000-8000-000000000004','parity-session-activity-4-failed','[]','{"type":"invokeSkill","role":"work","skillName":"factory-build"}','failed',1,1,'run_failed','2026-03-02T00:00:00Z','2026-03-03T00:00:00Z','2026-03-03T00:00:00Z',NULL),
 ('76400000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000012','activity-4-new','76100000-0000-4000-8000-000000000004','parity-session-activity-4-pending','[]','{"type":"transition","board":"work","stage":"execute"}','pending',0,0,NULL,'2099-01-01T00:00:00Z','2026-03-04T00:00:00Z','2026-03-04T00:00:00Z',NULL),
 ('76400000-0000-4000-8000-000000000006','local','a1000000-0000-4000-8000-000000000012','activity-5-old','76100000-0000-4000-8000-000000000005','parity-session-activity-5-proposed','[]','{"type":"transition","board":"work","stage":"planning"}','proposed',0,0,NULL,'2099-01-01T00:00:00Z','2026-03-03T00:00:00Z','2026-03-03T00:00:00Z',NULL),
 ('76400000-0000-4000-8000-000000000007','local','a1000000-0000-4000-8000-000000000012','activity-5-new','76100000-0000-4000-8000-000000000005','parity-session-activity-5-leased','[]','{"type":"transition","board":"work","stage":"execute"}','leased',0,0,NULL,'2099-01-01T00:00:00Z','2026-03-04T00:00:00Z','2026-03-04T00:00:00Z',NULL),
 ('76400000-0000-4000-8000-000000000008','local','a1000000-0000-4000-8000-000000000012','activity-6-old','76100000-0000-4000-8000-000000000006','parity-session-activity-6-failed','[]','{"type":"invokeSkill","role":"work","skillName":"factory-build"}','failed',1,1,'run_failed','2026-03-02T00:00:00Z','2026-03-03T00:00:00Z','2026-03-03T00:00:00Z',NULL),
 ('76400000-0000-4000-8000-000000000009','local','a1000000-0000-4000-8000-000000000012','activity-6-new','76100000-0000-4000-8000-000000000006','parity-session-activity-6-succeeded','[]','{"type":"transition","board":"work","stage":"done"}','succeeded',0,0,NULL,'2026-03-02T00:00:00Z','2026-03-04T00:00:00Z','2026-03-04T00:00:00Z','2026-03-04T00:00:00Z');

-- Pending suppresses both an older failure and proposal; leased suppresses both too.
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id,
    idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, failure_code,
    available_at, created_at, updated_at)
VALUES
 ('76400000-0000-4000-8000-000000000021','local','a1000000-0000-4000-8000-000000000012','activity-4-old-proposal','76100000-0000-4000-8000-000000000004','parity-session-activity-4-proposal','[]','{"type":"transition","board":"work","stage":"planning"}','proposed',0,0,NULL,'2099-01-01T00:00:00Z','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76400000-0000-4000-8000-000000000022','local','a1000000-0000-4000-8000-000000000012','activity-5-old-failure','76100000-0000-4000-8000-000000000005','parity-session-activity-5-failed','[]','{"type":"invokeSkill","role":"work","skillName":"factory-build"}','failed',1,1,'run_failed','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z','2026-03-02T00:00:00Z'),
 ('76400000-0000-4000-8000-000000000023','local','a1000000-0000-4000-8000-000000000012','activity-7-failed','76100000-0000-4000-8000-000000000007','parity-session-activity-7-failed','[]','{"type":"invokeSkill","role":"work","skillName":"factory-build"}','failed',1,1,'run_failed','2026-03-02T00:00:00Z','2026-03-03T00:00:00Z','2026-03-03T00:00:00Z');

-- The remaining visible/invisible-scope controls carry failed decisions, which must not
-- surface without an eligible visible, attached, nonperson source-control session.
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id,
    idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, failure_code,
    available_at, created_at, updated_at)
SELECT ('76400000-0000-4000-8000-' || lpad((n + 9)::text, 12, '0'))::uuid,
       CASE WHEN n = 10 THEN 'other-org' ELSE 'local' END,
       'a1000000-0000-4000-8000-000000000012', 'activity-hidden-' || n,
       '76100000-0000-4000-8000-' || lpad(n::text, 12, '0'),
       'parity-session-activity-' || n || '-hidden', '[]',
       '{"type":"invokeSkill","role":"work","skillName":"factory-build"}', 'failed', 1, 1,
       'run_failed', '2026-03-02T00:00:00Z', '2026-03-05T00:00:00Z', '2026-03-05T00:00:00Z'
FROM generate_series(8, 11) AS n;
-- Failed decision for the unattached session control (card 12 has no sessions map).
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id,
    idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, failure_code,
    available_at, created_at, updated_at)
VALUES ('76400000-0000-4000-8000-000000000025','local','a1000000-0000-4000-8000-000000000012','activity-12','76100000-0000-4000-8000-000000000012','parity-session-activity-12-unattached','[]','{"type":"invokeSkill","role":"work","skillName":"factory-build"}','failed',1,1,'run_failed','2026-03-02T00:00:00Z','2026-03-05T00:00:00Z','2026-03-05T00:00:00Z');

-- Decisions target board-card IDs, not portable work items.
UPDATE factory_deferred_decisions d SET work_item_id = b.id::text
FROM factory_board_items b
WHERE d.idempotency_key LIKE 'parity-session-activity-%'
  AND b.work_item_id = d.work_item_id
  AND b.org_id = d.org_id AND b.factory_project_id = d.factory_project_id;

UPDATE factory_deferred_decisions SET lease_expires_at = '2099-01-01T00:00:00Z'
WHERE id = '76400000-0000-4000-8000-000000000007';
-- Session 2 stays unready: the original activity reader does not gate on readiness, so card 2 must still be waiting.
UPDATE source_control_sessions SET resources_migrated_at = created_at, visibility_checked_at = created_at
WHERE id BETWEEN '76300000-0000-4000-8000-000000000001' AND '76300000-0000-4000-8000-000000000013'
  AND id <> '76300000-0000-4000-8000-000000000002';
COMMIT;
SQL
}
