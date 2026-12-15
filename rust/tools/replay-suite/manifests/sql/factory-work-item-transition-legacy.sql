DELETE FROM factory_deferred_decisions WHERE factory_project_id='$project';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (SELECT id::text FROM factory_rule_ingress WHERE factory_project_id='$project');
DELETE FROM factory_rule_ingress WHERE factory_project_id='$project';
DELETE FROM audit_events WHERE factory_project_id='$project';
DELETE FROM work_items WHERE factory_project_id='$project';
DELETE FROM factory_work_items WHERE factory_project_id='$project';
DELETE FROM factory_board_items WHERE factory_project_id='$project';
DELETE FROM factory_board_phases WHERE factory_project_id='$project';
DELETE FROM factory_boards WHERE factory_project_id='$project';
DELETE FROM factory_projects WHERE id='$project';
INSERT INTO factory_projects (id,org_id,created_by,name,description,model_scope,default_thinking_level,auto_run_enabled,created_at,updated_at)
VALUES ('$project','local','local','Legacy transition parity','isolated fixture','hybrid','low',false,now(),now());
INSERT INTO factory_boards (id,org_id,factory_project_id,board_key,name,position,revision,created_by,created_at,updated_by,updated_at)
VALUES (gen_random_uuid(),'local','$project','triage-lab','Triage Lab',0,1,'local',now(),'local',now());
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind,next_phases,auto_start)
VALUES (gen_random_uuid(),'local','$project','triage-lab','queued',0,'Queued','resting','["held"]',false),
       (gen_random_uuid(),'local','$project','triage-lab','held',1,'Held','resting',NULL,false);
INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES (
  '$card', 'local', '$project', 'triage-lab', NULL, NULL, NULL,
  'Legacy transition fixture', NULL, '["queued"]',
  '[{"stage":"queued","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',
  '{}', '{}', NULL, 5, 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z'
);
