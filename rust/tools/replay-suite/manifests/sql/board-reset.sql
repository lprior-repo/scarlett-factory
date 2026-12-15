DELETE FROM factory_board_items WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_work_items WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_intake_decisions WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_intake_routes WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_intake_route_locks WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM audit_events WHERE org_id='$org' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='$org' AND id='$project';

INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','$org','local','Board reset synthetic project',now(),now());

SELECT 'board', to_jsonb(t)-ARRAY['id','created_at','updated_at'] FROM factory_boards t
 WHERE org_id='$org' AND factory_project_id='$project' ORDER BY board_key;
SELECT 'phase', to_jsonb(t)-ARRAY['id','created_at','updated_at'] FROM factory_board_phases t
 WHERE org_id='$org' AND factory_project_id='$project' ORDER BY board_key,position;
SELECT 'version', to_jsonb(t)-ARRAY['id','created_at','updated_at','version'] FROM factory_board_definition_versions t
 WHERE org_id='$org' AND factory_project_id='$project';
SELECT 'audit', to_jsonb(t)-ARRAY['id','occurred_at','created_at','updated_at'] FROM audit_events t
 WHERE org_id='$org' AND factory_project_id='$project' ORDER BY action, targets::text;

UPDATE factory_boards SET name='Work oracle-mutated', revision=revision+1
 WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work';

CREATE FUNCTION fail_reset_version_fixture() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN
  IF NEW.org_id = '$org' AND NEW.factory_project_id = '$project' THEN
    RAISE EXCEPTION 'board-reset parity rollback fixture';
  END IF;
  RETURN NEW;
END
\$\$;
CREATE TRIGGER fail_reset_version_fixture BEFORE INSERT OR UPDATE ON factory_board_definition_versions
FOR EACH ROW EXECUTE FUNCTION fail_reset_version_fixture();

UPDATE factory_board_phases SET kind='resting'
 WHERE org_id='$org' AND factory_project_id='$project' AND board_key='work' AND phase_key='planning';
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,description,kind,runner,next_phases,auto_start,auto_start_when,exit_tool,tools,outcomes)
VALUES ('73000000-0000-4000-8000-0000000001f1','$org','$project','work','reset-oracle-obsolete',99,'Obsolete oracle phase',NULL,'working',NULL,NULL,false,NULL,NULL,NULL,NULL);
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES ('71000000-0000-4000-8000-0000000001f1','$org','$project','Obsolete phase card',now(),now()),
       ('71000000-0000-4000-8000-0000000001f2','$org','$project','Changed-kind phase card A',now(),now()),
       ('71000000-0000-4000-8000-0000000001f3','$org','$project','Changed-kind phase card B',now(),now());
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at)
VALUES ('72000000-0000-4000-8000-0000000001f1','$org','$project','71000000-0000-4000-8000-0000000001f1','work','["reset-oracle-obsolete"]','[]','{}','local',now(),now()),
       ('72000000-0000-4000-8000-0000000001f2','$org','$project','71000000-0000-4000-8000-0000000001f2',NULL,'["planning"]','[]','{}','local',now(),now()),
       ('72000000-0000-4000-8000-0000000001f3','$org','$project','71000000-0000-4000-8000-0000000001f3','work','["planning"]','[]','{}','local',now(),now());

INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES ('71000000-0000-4000-8000-0000000001e1','$org','$project','Open review card',now(),now());
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at)
VALUES ('72000000-0000-4000-8000-0000000001e1','$org','$project','71000000-0000-4000-8000-0000000001e1','review','["planning"]','[]','{}','local',now(),now());

DELETE FROM factory_board_phases WHERE org_id='$org' AND factory_project_id='$project' AND board_key='review';
DELETE FROM factory_boards WHERE org_id='$org' AND factory_project_id='$project' AND board_key='review';
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('74000000-0000-4000-8000-0000000001a1', '$org', '$project', 'review', 'Review', 0, 1,
        'factory', '2026-02-01T00:00:00Z', 'factory', '2026-02-01T00:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES ('74000000-0000-4000-8000-0000000001b0', '$org', '$project', 'review', 'intake', 0, 'Intake', 'resting', NULL, '["review","done","canceled"]', false, NULL),
       ('74000000-0000-4000-8000-0000000001b1', '$org', '$project', 'review', 'review', 1, 'Reviewing', 'working', NULL, '["intake","done","canceled"]', false, NULL),
       ('74000000-0000-4000-8000-0000000001b2', '$org', '$project', 'review', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('74000000-0000-4000-8000-0000000001b3', '$org', '$project', 'review', 'canceled', 3, 'Canceled', 'terminal', NULL, '[]', false, NULL);
