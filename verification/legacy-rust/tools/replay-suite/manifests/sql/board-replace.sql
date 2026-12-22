BEGIN;
DELETE FROM factory_board_items WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_work_items WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='local' AND id='$project';
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','local','local','Synthetic board edit project',now(),now());
COMMIT;

SELECT jsonb_build_object(
    'board',(SELECT to_jsonb(b) FROM factory_boards b WHERE org_id='local' AND factory_project_id='$project' AND board_key='oracle-board'),
    'phases',(SELECT jsonb_agg(to_jsonb(p) ORDER BY position) FROM factory_board_phases p WHERE org_id='local' AND factory_project_id='$project' AND board_key='oracle-board'),
    'versions',(SELECT to_jsonb(v) FROM factory_board_definition_versions v WHERE org_id='local' AND factory_project_id='$project'),
    'audits',(SELECT jsonb_agg(to_jsonb(a) ORDER BY action,targets::text) FROM audit_events a WHERE org_id='local' AND factory_project_id='$project'));

INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES ('f2110000-0000-4000-8000-000000000001','local','$project','Synthetic card running',now(),now()),
       ('f2110000-0000-4000-8000-000000000002','local','$project','Synthetic card done',now(),now());
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at)
VALUES ('f2120000-0000-4000-8000-000000000001','local','$project','f2110000-0000-4000-8000-000000000001','oracle-board','["build","build","done"]','[]','{}','local',now(),now()),
       ('f2120000-0000-4000-8000-000000000002','local','$project','f2110000-0000-4000-8000-000000000002','oracle-board','["done"]','[]','{}','local',now(),now());

CREATE FUNCTION reject_board_replace_version_fixture() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN
  IF NEW.org_id = 'local' AND NEW.factory_project_id = '$project' AND EXISTS (
    SELECT 1 FROM factory_boards WHERE org_id = NEW.org_id AND factory_project_id = NEW.factory_project_id
      AND board_key = 'oracle-board' AND name = 'Late rollback'
  ) THEN
    RAISE EXCEPTION 'board edit parity rollback fixture';
  END IF;
  RETURN NEW;
END
\$\$;
CREATE TRIGGER reject_board_replace_version_fixture BEFORE INSERT OR UPDATE ON factory_board_definition_versions
FOR EACH ROW EXECUTE FUNCTION reject_board_replace_version_fixture();

DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project' AND board_key='review';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project' AND board_key='review';
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES ('75000000-0000-4000-8000-0000000001a1', 'local', '$project', 'review', 'Review', 0, 1,
        'factory', '2026-02-01T00:00:00Z', 'factory', '2026-02-01T00:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, tools)
VALUES ('75000000-0000-4000-8000-0000000001b0', 'local', '$project', 'review', 'intake', 0, 'Intake', 'resting', NULL, '["review","done","canceled"]', false, NULL),
       ('75000000-0000-4000-8000-0000000001b1', 'local', '$project', 'review', 'review', 1, 'Reviewing', 'working', NULL, '["intake","done","canceled"]', false, NULL),
       ('75000000-0000-4000-8000-0000000001b2', 'local', '$project', 'review', 'done', 2, 'Done', 'terminal', NULL, '[]', false, NULL),
       ('75000000-0000-4000-8000-0000000001b3', 'local', '$project', 'review', 'canceled', 3, 'Canceled', 'terminal', NULL, '[]', false, NULL);
