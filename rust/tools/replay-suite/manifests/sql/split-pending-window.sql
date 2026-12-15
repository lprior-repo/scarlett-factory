BEGIN;
DO $$ BEGIN
  IF to_regclass('factory_work_item_split_state') IS NOT NULL THEN
    DELETE FROM factory_work_item_split_state WHERE id = 'work_item_split';
  END IF;
END $$;
DO $$ BEGIN
  IF to_regclass('work_items') IS NOT NULL THEN
    DELETE FROM work_items WHERE id::text IN ('d6000000-0000-4000-8000-000000000201','d6000000-0000-4000-8000-000000000202');
  END IF;
END $$;
DELETE FROM factory_work_item_sources WHERE work_item_id IN (
  '71000000-0000-4000-8000-000000000201','71000000-0000-4000-8000-000000000202','71000000-0000-4000-8000-000000000203',
  'd6000000-0000-4000-8000-000000000201','d6000000-0000-4000-8000-000000000202');
DELETE FROM factory_board_items WHERE id::text IN (
  '72000000-0000-4000-8000-000000000201','72000000-0000-4000-8000-000000000202','72000000-0000-4000-8000-000000000203');
DELETE FROM factory_work_items WHERE id::text IN (
  '71000000-0000-4000-8000-000000000201','71000000-0000-4000-8000-000000000202','71000000-0000-4000-8000-000000000203');
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at) VALUES
 ('71000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','Split card with work row','2026-03-01','2026-03-01');
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at) VALUES
 ('72000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','work','["planning"]','[]','{}','{}',1,'local','2026-03-01','2026-03-01','2026-03-01'),
 ('72000000-0000-4000-8000-000000000203','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000203','work','["planning"]','[]','{}','{}',1,'local','2026-03-01','2026-03-01','2026-03-01');
INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,state,labels,metadata,role,revision,synced_at,created_at,updated_at) VALUES
 ('73000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','issue','issue:window-1','window#1','https://github.com/parity-fixture/repository/issues/1','open','[]','{"githubIssueNumber":1,"state":"open"}','origin',1,'2026-03-01','2026-03-01','2026-03-01'),
 ('73000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','pull-request','pull-request:17','window#17','https://github.com/parity-fixture/repository/pull/17','open','[]','{"githubPullRequestNumber":17,"state":"open"}','attached',1,'2026-03-01','2026-03-01','2026-03-01');
COMMIT;

BEGIN;
CREATE TABLE IF NOT EXISTS factory_work_item_split_state (
  id text PRIMARY KEY, legacy_updated_at timestamptz, legacy_id text, completed_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS work_items (
  id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, board text,
  external_source json, source_key text, claim_key text, parent_work_item_id text, title text NOT NULL,
  description text, stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL,
  metadata json, triage_type text, autonomy_armed_at timestamptz, plans_preapproved_at timestamptz,
  accepted_at timestamptz, comment_count integer DEFAULT 0, feed_activity_at timestamptz,
  revision integer DEFAULT 1, created_by text NOT NULL, created_at timestamptz NOT NULL,
  updated_at timestamptz NOT NULL
);
INSERT INTO work_items (id,org_id,factory_project_id,board,external_source,source_key,parent_work_item_id,title,description,stages,stage_history,sessions,metadata,triage_type,revision,created_by,created_at,updated_at) VALUES
 ('d6000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','work',NULL,NULL,NULL,'Window legacy card','before','["done"]','[]','{}','{}',NULL,1,'local','2026-01-10T00:00:00Z','2026-01-10T00:00:00Z'),
 ('d6000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','work',NULL,NULL,NULL,'Window legacy card for the working PR','before','["planning"]','[]','{}','{}',NULL,1,'local','2026-01-11T00:00:00Z','2026-01-11T00:00:00Z');
COMMIT;

SELECT 'boards' || chr(9) || regexp_replace(to_jsonb(b)::text, '$stamp', '<ts>', 'g') FROM factory_board_items b WHERE b.org_id='local' AND b.factory_project_id='$project'
UNION ALL SELECT 'work' || chr(9) || regexp_replace(to_jsonb(w)::text, '$stamp', '<ts>', 'g') FROM factory_work_items w WHERE w.org_id='local' AND w.factory_project_id='$project'
UNION ALL SELECT 'sources' || chr(9) || regexp_replace(to_jsonb(s)::text, '$stamp', '<ts>', 'g') FROM factory_work_item_sources s WHERE s.org_id='local' AND s.factory_project_id='$project'
UNION ALL SELECT 'marker' || chr(9) || regexp_replace(to_jsonb(m)::text, '$stamp', '<ts>', 'g') FROM factory_work_item_split_state m WHERE m.id='work_item_split';
