# Verbatim SQL from work-item-starters-legacy-fixtures.sql. Usage: . sql/work-item-starters-legacy-fixtures.sh; work_item_starters_legacy_fixtures_sql | psql ...
# The same cases as work-item-starters-fixtures.sh, stored as legacy `work_items` rows (ids d5100000-…)
# for MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run. The dry-run guard refuses any migrated board row, so
# this fixture clears factory_board_items; the split fixture reseeds them when it runs again.
work_item_starters_legacy_fixtures_sql() {
  cat <<'SQL'
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DELETE FROM factory_board_items;
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-work-item-starters-%';
DELETE FROM work_items WHERE id::text LIKE 'd5100000-0000-4000-8000-%';

INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES
 ('d5000000-0000-4000-8000-000000000001','local','local','Starter counts',now(),now()),
 ('d5000000-0000-4000-8000-000000000002','local','local','Other starter project',now(),now()),
 ('d5000000-0000-4000-8000-000000000004','local','local','Empty starter project',now(),now()),
 ('d5000000-0000-4000-8000-000000000007','other-org','other-org','Foreign starter project',now(),now())
ON CONFLICT (id) DO NOTHING;

INSERT INTO work_items (id,org_id,factory_project_id,board,external_source,source_key,title,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at)
SELECT ('d5100000-0000-4000-8000-'||lpad(f.n::text,12,'0'))::uuid,
 CASE WHEN f.n=15 THEN 'other-org' ELSE 'local' END,
 'd5000000-0000-4000-8000-'||CASE f.n WHEN 15 THEN '000000000007' WHEN 16 THEN '000000000002' ELSE '000000000001' END,
 'work',
 jsonb_build_object('type',CASE WHEN f.n BETWEEN 1 AND 6 THEN 'pull-request' ELSE 'issue' END,
   'integrationId','github','externalId','starter:'||lpad(f.n::text,3,'0'),
   'url','https://github.com/parity-fixture/starter/'||CASE WHEN f.n BETWEEN 1 AND 6 THEN 'pull' ELSE 'issues' END||'/'||lpad(f.n::text,3,'0')),
 'starter#'||lpad(f.n::text,3,'0'),
 f.title,
 CASE WHEN f.n=10 THEN '["done"]'::jsonb ELSE '["intake"]'::jsonb END,
 CASE WHEN f.n=11 THEN '[{"stage":"triage","enteredAt":"2026-01-01T00:00:00Z"}]'::jsonb ELSE '[]'::jsonb END,
 CASE WHEN f.n=11 THEN '{"triage":"starter-triage-session"}'::jsonb ELSE '{}'::jsonb END,
 jsonb_strip_nulls(jsonb_build_object(
   'githubPullRequestNumber', CASE WHEN f.n BETWEEN 1 AND 6 THEN f.n END,
   'state', CASE WHEN f.n=3 THEN 'closed' ELSE 'open' END,
   'draft', CASE WHEN f.n=4 THEN true END,
   'sourceCreatedAt', CASE WHEN f.src IS NOT NULL THEN to_char((now()-f.src) AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') END,
   'pullRequestHeadSha', CASE f.n WHEN 5 THEN 'head-a' WHEN 6 THEN 'head-b' END,
   'factoryAuthored', CASE WHEN f.n IN (5,6) THEN true END,
   'reviewVerdict', CASE WHEN f.n IN (5,6) THEN 'request changes' END,
   'reviewedHeadSha', CASE f.n WHEN 5 THEN 'HEAD-A' WHEN 6 THEN 'OLD-HEAD' END,
   'labels', f.labels)),
 1,'local',now()-f.age,now()
FROM (VALUES
 (1,'Open old PR',interval '60 days',interval '45 days','[]'::jsonb),
 (2,'Open recent PR',interval '4 days',interval '3 days','[]'::jsonb),
 (3,'Closed PR',interval '2 days',interval '2 days','[]'::jsonb),
 (4,'Draft PR',interval '2 days',interval '2 days','[]'::jsonb),
 (5,'Current requested changes',interval '2 days',interval '2 days','[]'::jsonb),
 (6,'Stale requested changes',interval '2 days',interval '2 days','[]'::jsonb),
 (7,'Bug label',interval '2 days',NULL,'[{"name":"bug"},{"name":"Area:Infra"}]'::jsonb),
 (8,'Sweep A',interval '2 days',NULL,'[{"name":"Aardvark"}]'::jsonb),
 (9,'Sweep Z',interval '2 days',NULL,'[{"name":"Zulu"}]'::jsonb),
 (10,'Terminal failure',interval '2 days',NULL,'[]'::jsonb),
 (11,'Proposal after failure',interval '2 days',NULL,'[]'::jsonb),
 (12,'Pending after failure',interval '2 days',NULL,'[]'::jsonb),
 (13,'Failure out of page',interval '2 days',NULL,'[]'::jsonb),
 (14,'Future lease',interval '2 days',NULL,'[]'::jsonb),
 (15,'Other org',interval '2 days',NULL,'[]'::jsonb),
 (16,'Other project',interval '2 days',NULL,'[]'::jsonb)
) AS f(n,title,age,src,labels);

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
 'starter-'||n,'d5100000-0000-4000-8000-'||lpad(card::text,12,'0'),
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
-- A custom-board row with valid id/stages but array-valued metadata: starter counts read only
-- id/stages/board for it, so it must not refuse the whole project list (ReviewStoredExtras).
INSERT INTO work_items (id,org_id,factory_project_id,board,external_source,source_key,title,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at)
VALUES ('d5100000-0000-4000-8000-000000000017','local','d5000000-0000-4000-8000-000000000001','custom-x',
 '{"type":"issue","integrationId":"github","externalId":"starter:017"}','starter#017','Custom board array metadata',
 '["intake"]','[]','{}','["not","an","object"]',1,'local',now(),now());
-- Legacy-mode GET /work-items/starters coverage (MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run).
-- Cards live in the legacy work_items table; the project is dedicated to this replay.
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-legacy-starters-%';
DELETE FROM work_items WHERE id::text LIKE 'd6100000-0000-4000-8000-%';

INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES ('d6000000-0000-4000-8000-000000000001', 'local', 'local', 'Legacy starter counts',
        'org', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
ON CONFLICT (id) DO NOTHING;

INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES
  ('d6100000-0000-4000-8000-000000000001', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy planning card', NULL, '["planning"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-10T00:00:00Z', '2026-01-10T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000002', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy review card', NULL, '["review"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-11T00:00:00Z', '2026-01-11T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000003', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy untriaged card', NULL, '["intake"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-12T00:00:00Z', '2026-01-12T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000004', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', NULL, NULL, NULL, 'Legacy bug card', NULL, '["planning"]', '[]', '{}', '{}',
   'bug', 1, 'local', '2026-01-13T00:00:00Z', '2026-01-13T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000005', 'local', 'd6000000-0000-4000-8000-000000000001',
   'review', NULL, NULL, NULL, 'Legacy retired review card', NULL, '["review"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-01-14T00:00:00Z', '2026-01-14T00:00:00Z'),
  ('d6100000-0000-4000-8000-000000000006', 'local', 'd6000000-0000-4000-8000-000000000001',
   'work', '{"type":"pull-request","integrationId":"github","externalId":"github:parity:pull-request:legacy-6","url":"https://example.invalid/pr/legacy-6"}',
   NULL, NULL, 'Legacy open PR card', NULL, '["review"]', '[]', '{}', '{}',
   NULL, 1, 'local', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z');

INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, failure_code, available_at, created_at, updated_at)
VALUES
  ('d6400000-0000-4000-8000-000000000001', 'local', 'd6000000-0000-4000-8000-000000000001', 'legacy-starter-page',
   'd6100000-0000-4000-8000-000000000001', 'parity-legacy-starters-1', '[]',
   '{"type":"transition","board":"work","stage":"planning"}', 'failed', 1, 1, 'run_failed',
   now() + interval '1 day', '2026-12-02T00:00:00Z', '2026-12-02T00:00:00Z'),
  ('d6400000-0000-4000-8000-000000000002', 'local', 'd6000000-0000-4000-8000-000000000001', 'legacy-starter-page',
   'd6100000-0000-4000-8000-000000000002', 'parity-legacy-starters-2', '[]',
   '{"type":"transition","board":"work","stage":"planning"}', 'proposed', 0, 0, NULL,
   now() + interval '1 day', '2026-12-03T00:00:00Z', '2026-12-03T00:00:00Z');
COMMIT;
SQL
}
