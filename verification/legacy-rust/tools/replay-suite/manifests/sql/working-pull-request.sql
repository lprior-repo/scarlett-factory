BEGIN;
DELETE FROM audit_events WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000001'
  AND (targets::jsonb -> 0 ->> 'id') IN ('72000000-0000-4000-8000-000000000201','72000000-0000-4000-8000-000000000202');
DELETE FROM factory_work_item_sources WHERE work_item_id IN (
  '71000000-0000-4000-8000-000000000201','71000000-0000-4000-8000-000000000202','71000000-0000-4000-8000-000000000203');
DELETE FROM factory_board_versions WHERE org_id='local' AND factory_project_id='a1000000-0000-4000-8000-000000000001';
DELETE FROM factory_board_items WHERE id::text IN (
  '72000000-0000-4000-8000-000000000201','72000000-0000-4000-8000-000000000202',
  '72000000-0000-4000-8000-000000000203');
DELETE FROM factory_work_items WHERE id::text IN (
  '71000000-0000-4000-8000-000000000201','71000000-0000-4000-8000-000000000202',
  '71000000-0000-4000-8000-000000000203');
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at) VALUES
 ('71000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','Synthetic issue with attached PR','2026-03-01','2026-03-01'),
 ('71000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','Synthetic PR card','2026-03-01','2026-03-01'),
 ('71000000-0000-4000-8000-000000000203','local','a1000000-0000-4000-8000-000000000002','Other project issue','2026-03-01','2026-03-01');
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at) VALUES
 ('72000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','work','["planning"]','[]','{}','{"keep":"yes","openPullRequestNumber":4,"pullRequestHeadSha":"abc","pullRequestHeadAt":"2026-03-01T00:00:00Z","pullRequestHeadDeliveryId":"delivery"}',1,'local','2026-03-01','2026-03-01','2026-03-01'),
 ('72000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000202','work','["planning"]','[]','{}','{}',1,'local','2026-03-01','2026-03-01','2026-03-01'),
 ('72000000-0000-4000-8000-000000000203','local','a1000000-0000-4000-8000-000000000002','71000000-0000-4000-8000-000000000203','work','["planning"]','[]','{}','{}',1,'local','2026-03-01','2026-03-01','2026-03-01');
-- Synthetic hosted repository URLs; attached PR is deliberately the only eligible selection.
INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,state,labels,metadata,role,revision,synced_at,created_at,updated_at) VALUES
 ('73000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','issue','issue:synthetic-1','synthetic#1','https://github.com/parity-fixture/repository/issues/1','open','[]','{"githubIssueNumber":1,"state":"open"}','origin',1,'2026-03-01','2026-03-01','2026-03-01'),
 ('73000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','pull-request','pull-request:17','synthetic#17','https://github.com/parity-fixture/repository/pull/17','open','[]','{"githubPullRequestNumber":17,"state":"open"}','attached',1,'2026-03-01','2026-03-01','2026-03-01'),
 ('73000000-0000-4000-8000-000000000203','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','pull-request','pull-request:18','synthetic#18','https://github.com/parity-fixture/repository/pull/18','closed','[]','{"githubPullRequestNumber":18,"state":"closed"}','attached',1,'2026-03-01','2026-03-01','2026-03-01'),
 ('73000000-0000-4000-8000-000000000204','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000202','github','github','pull-request','pull-request:19','synthetic#19','https://github.com/parity-fixture/repository/pull/19','open','[]','{"githubPullRequestNumber":19,"state":"open"}','origin',1,'2026-03-01','2026-03-01','2026-03-01');
COMMIT;

SELECT jsonb_build_object(
 'cards',(SELECT jsonb_agg(to_jsonb(b) ORDER BY b.id) FROM factory_board_items b WHERE b.id::text IN ('$card','72000000-0000-4000-8000-000000000202','72000000-0000-4000-8000-000000000203')),
 'work',(SELECT jsonb_agg(to_jsonb(w) ORDER BY w.id) FROM factory_work_items w WHERE w.id::text IN ('$work','71000000-0000-4000-8000-000000000202','71000000-0000-4000-8000-000000000203')),
 'sources',(SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM factory_work_item_sources s WHERE s.work_item_id IN ('$work','71000000-0000-4000-8000-000000000202')),
 'version',(SELECT to_jsonb(v) FROM factory_board_versions v WHERE v.org_id='local' AND v.factory_project_id='$project'),
 'audit',(SELECT COALESCE(jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY a.action,a.context), '[]'::jsonb) FROM audit_events a WHERE a.org_id='local' AND a.factory_project_id='$project' AND a.action='factory.work_item.updated' AND (a.targets::jsonb->0->>'id') IN ('$card','72000000-0000-4000-8000-000000000202'))
);
