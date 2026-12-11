# Verbatim SQL from work-item-starters-fixtures.sql. Usage: . sql/work-item-starters-fixtures.sh; work_item_starters_fixtures_sql | psql ...
work_item_starters_fixtures_sql() {
  cat <<'SQL'
-- Synthetic GET /work-items/starters coverage. This replay has its own projects
-- so its cards cannot change the population counted by the scoped-list replay.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-work-item-starters-%';
DELETE FROM factory_work_item_sources WHERE work_item_id::text LIKE 'd5100000-0000-4000-8000-%';
DELETE FROM factory_board_items WHERE id::text LIKE 'd5200000-0000-4000-8000-%';
DELETE FROM factory_work_items WHERE id::text LIKE 'd5100000-0000-4000-8000-%';

INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES
 ('d5000000-0000-4000-8000-000000000001','local','local','Starter counts',now(),now()),
 ('d5000000-0000-4000-8000-000000000002','local','local','Other starter project',now(),now()),
 ('d5000000-0000-4000-8000-000000000004','local','local','Empty starter project',now(),now()),
 ('d5000000-0000-4000-8000-000000000007','other-org','other-org','Foreign starter project',now(),now())
ON CONFLICT (id) DO NOTHING;

-- Intake is the resting phase of Work. The open pull requests exercise source state,
-- draft, review verdict/head freshness, and the 30-day review horizon.
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
SELECT ('d5100000-0000-4000-8000-'||lpad(n::text,12,'0'))::uuid,
 CASE WHEN n=15 THEN 'other-org' ELSE 'local' END,
 'd5000000-0000-4000-8000-'||CASE n WHEN 15 THEN '000000000007' WHEN 16 THEN '000000000002' ELSE '000000000001' END,
 title,now()-age,now()
FROM (VALUES
 (1,'Open old PR',interval '60 days'), (2,'Open recent PR',interval '4 days'),
 (3,'Closed PR',interval '2 days'), (4,'Draft PR',interval '2 days'),
 (5,'Current requested changes',interval '2 days'), (6,'Stale requested changes',interval '2 days'),
 (7,'Bug label',interval '2 days'), (8,'Sweep A',interval '2 days'), (9,'Sweep Z',interval '2 days'),
 (10,'Terminal failure',interval '2 days'), (11,'Proposal after failure',interval '2 days'),
 (12,'Pending after failure',interval '2 days'), (13,'Failure out of page',interval '2 days'),
 (14,'Future lease',interval '2 days'), (15,'Other org',interval '2 days'),
 (16,'Other project',interval '2 days')
) AS fixtures(n,title,age);
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
SELECT ('d5200000-0000-4000-8000-'||right(w.id::text,12))::uuid,w.org_id,w.factory_project_id,w.id,
 'work', CASE WHEN right(w.id::text,12) IN ('000000000010') THEN '["done"]'::jsonb ELSE '["intake"]'::jsonb END,
 CASE WHEN right(w.id::text,12)='000000000011' THEN '[{"stage":"triage","enteredAt":"2026-01-01T00:00:00Z"}]'::jsonb ELSE '[]'::jsonb END,
 CASE WHEN right(w.id::text,12)='000000000011' THEN '{"triage":"starter-triage-session"}'::jsonb ELSE '{}'::jsonb END,
 CASE right(w.id::text,12)
   WHEN '000000000005' THEN '{"factoryAuthored":true,"reviewVerdict":"request changes","reviewedHeadSha":"HEAD-A"}'::jsonb
   WHEN '000000000006' THEN '{"factoryAuthored":true,"reviewVerdict":"request changes","reviewedHeadSha":"OLD-HEAD"}'::jsonb
   ELSE '{}'::jsonb END,
 1,'local',w.created_at,w.updated_at,w.updated_at
FROM factory_work_items w WHERE w.id::text LIKE 'd5100000-0000-4000-8000-%';
INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,state,labels,metadata,role,revision,synced_at,created_at,updated_at)
SELECT ('d5300000-0000-4000-8000-'||right(w.id::text,12))::uuid,w.org_id,w.factory_project_id,w.id::text,'github','github',
 CASE WHEN right(w.id::text,12) BETWEEN '000000000001' AND '000000000006' THEN 'pull-request' ELSE 'issue' END,
 'starter:'||right(w.id::text,3),'starter#'||right(w.id::text,3),
 'https://github.com/parity-fixture/starter/pull/'||right(w.id::text,3),
 CASE WHEN right(w.id::text,12)='000000000003' THEN 'closed' ELSE 'open' END,
 CASE right(w.id::text,12)
   WHEN '000000000007' THEN '["bug","Area:Infra"]'::jsonb
   WHEN '000000000008' THEN '["Aardvark"]'::jsonb
   WHEN '000000000009' THEN '["Zulu"]'::jsonb
   ELSE '[]'::jsonb END,
 CASE right(w.id::text,12)
   WHEN '000000000001' THEN jsonb_build_object('githubPullRequestNumber',1,'state','open','sourceCreatedAt',now()-interval '45 days')
   WHEN '000000000002' THEN jsonb_build_object('githubPullRequestNumber',2,'state','open','sourceCreatedAt',now()-interval '3 days')
   WHEN '000000000003' THEN jsonb_build_object('githubPullRequestNumber',3,'state','closed','sourceCreatedAt',now()-interval '2 days')
   WHEN '000000000004' THEN jsonb_build_object('githubPullRequestNumber',4,'state','open','draft',true,'sourceCreatedAt',now()-interval '2 days')
   WHEN '000000000005' THEN jsonb_build_object('githubPullRequestNumber',5,'pullRequestHeadSha','head-a','state','open','sourceCreatedAt',now()-interval '2 days')
   WHEN '000000000006' THEN jsonb_build_object('githubPullRequestNumber',6,'pullRequestHeadSha','head-b','state','open','sourceCreatedAt',now()-interval '2 days')
   ELSE '{}'::jsonb END,
 'origin',1,now(),w.created_at,w.updated_at
FROM factory_work_items w WHERE w.id::text LIKE 'd5100000-0000-4000-8000-%';

-- 50 newest visible rows fill the fixed page. Proposals do not supersede the
-- newest effect; pending/leased do. The 51st row is an intentionally hidden failure.
INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,evaluation_id,work_item_id,idempotency_key,causal_chain,decision,status,attempts,available_at,created_at,updated_at)
SELECT ('d5400000-0000-4000-8000-'||lpad(n::text,12,'0'))::uuid,'local','d5000000-0000-4000-8000-000000000001','starter-page',
 NULL,'parity-work-item-starters-'||n,'[]'::jsonb,'{"type":"transition","board":"work","stage":"planning"}'::jsonb,
 'proposed',0,now()+interval '1 day',now()-interval '10 minutes'-n*interval '1 second',now()-interval '10 minutes'-n*interval '1 second'
FROM generate_series(1,44) AS n;
INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,evaluation_id,work_item_id,idempotency_key,causal_chain,decision,status,attempts,failure_occurrence,failure_code,available_at,created_at,updated_at)
SELECT ('d5400000-0000-4000-8000-'||lpad(n::text,12,'0'))::uuid,
 CASE WHEN n=58 THEN 'other-org' ELSE 'local' END,
 'd5000000-0000-4000-8000-'||CASE n WHEN 59 THEN '000000000002' ELSE '000000000001' END,
 'starter-'||n,'d5200000-0000-4000-8000-'||lpad(card::text,12,'0'),
 'parity-work-item-starters-'||n,'[]','{"type":"transition","board":"work","stage":"planning"}',status,
 CASE WHEN status='failed' OR status='leased' THEN 1 ELSE 0 END,
 CASE WHEN status='failed' THEN 1 ELSE 0 END,CASE WHEN status='failed' THEN 'run_failed' END,
 now()+interval '1 day',now()-age,now()-age+CASE n WHEN 53 THEN interval '2 seconds' ELSE interval '0 seconds' END
FROM (VALUES
 (51,11,'proposed',interval '1 second'), (52,11,'failed',interval '2 seconds'),
 -- Equal creation time: ID, not updated_at, puts the pending row ahead of the failure.
 (53,12,'failed',interval '3 seconds'), (54,12,'pending',interval '3 seconds'),
 (55,14,'leased',interval '5 seconds'), (56,10,'failed',interval '6 seconds'),
 (57,13,'failed',interval '1 hour'), (58,11,'retry',interval '0 seconds'),
 (59,11,'retry',interval '0 seconds'), (60,11,'dismissed',interval '0 seconds')
) AS fixtures(n,card,status,age);
UPDATE factory_deferred_decisions SET lease_expires_at=now()+interval '1 day'
WHERE id='d5400000-0000-4000-8000-000000000055';
-- A board item whose work item row is missing: the original's card read cannot parse it.
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
VALUES ('d5200000-0000-4000-8000-0000000000ee','local','d5000000-0000-4000-8000-000000000002','d5100000-0000-4000-8000-0000000000ee',
 'work','["intake"]'::jsonb,'[]'::jsonb,'{}'::jsonb,'{}'::jsonb,1,'local',now(),now(),now());
COMMIT;
SQL
}
