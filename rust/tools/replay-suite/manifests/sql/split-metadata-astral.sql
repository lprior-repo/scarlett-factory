BEGIN;
CREATE TABLE IF NOT EXISTS factory_work_item_split_state (
  id text PRIMARY KEY, legacy_updated_at timestamptz, legacy_id text, completed_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS work_items (
  id uuid NOT NULL, org_id text NOT NULL, factory_project_id text NOT NULL, board text,
  external_source jsonb, source_key text, claim_key text, parent_work_item_id text, title text NOT NULL,
  description text, stages jsonb NOT NULL, stage_history jsonb NOT NULL, sessions jsonb NOT NULL,
  metadata jsonb, triage_type text, autonomy_armed_at timestamptz, plans_preapproved_at timestamptz,
  accepted_at timestamptz, comment_count integer DEFAULT 0 NOT NULL, feed_activity_at timestamptz,
  revision integer DEFAULT 1 NOT NULL, created_by text NOT NULL, created_at timestamptz NOT NULL,
  updated_at timestamptz NOT NULL, PRIMARY KEY (id)
);
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('b1000000-0000-4000-8000-000000000001','local','local','Split metadata project',now(),now())
ON CONFLICT (id) DO NOTHING;
INSERT INTO work_items (id,org_id,factory_project_id,board,external_source,source_key,parent_work_item_id,title,description,stages,stage_history,sessions,metadata,triage_type,revision,created_by,created_at,updated_at) VALUES
 ('e1000000-0000-4000-8000-000000000001','local','b1000000-0000-4000-8000-000000000001','work',NULL,NULL,NULL,'Split metadata card','text','["planning"]','[]','[]',:'metadata'::jsonb,NULL,1,'local','2026-01-10T00:00:00Z','2026-01-10T00:00:00Z');
COMMIT;

SELECT 'boards' || chr(9) || regexp_replace(to_jsonb(b)::text, '$stamp', '<ts>', 'g') FROM factory_board_items b WHERE b.org_id='local' AND b.factory_project_id='$project'
UNION ALL SELECT 'work' || chr(9) || regexp_replace(to_jsonb(w)::text, '$stamp', '<ts>', 'g') FROM factory_work_items w WHERE w.org_id='local' AND w.factory_project_id='$project'
UNION ALL SELECT 'sources' || chr(9) || regexp_replace(to_jsonb(s)::text, '$stamp', '<ts>', 'g') FROM factory_work_item_sources s WHERE s.org_id='local' AND s.factory_project_id='$project'
UNION ALL SELECT 'marker' || chr(9) || regexp_replace(to_jsonb(m)::text, '$stamp', '<ts>', 'g') FROM factory_work_item_split_state m WHERE m.id='work_item_split';
