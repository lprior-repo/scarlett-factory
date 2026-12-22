BEGIN;
DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_skill_overrides WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='local' AND id='$project';
COMMIT;

INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','local','local','Board create fixture',now(),now());
INSERT INTO factory_skill_overrides
    (id,org_id,factory_project_id,skill_name,content,base_hash,kind,updated_by,updated_at)
VALUES (gen_random_uuid(),'local','$project','parity-created-board-skill','Fixture body','fixture','created','local',now());

SELECT jsonb_agg(jsonb_build_array(board_key,position,revision,created_by,updated_by,name,description,
       created_at=updated_at) ORDER BY position) FROM factory_boards
WHERE org_id='local' AND factory_project_id='$project';
SELECT jsonb_agg(to_jsonb(p)-'id' ORDER BY board_key,position) FROM factory_board_phases p
WHERE org_id='local' AND factory_project_id='$project' AND board_key <> 'work';
SELECT jsonb_build_object('seeded',seeded_boards,'migrations',applied_migrations) FROM factory_board_definition_versions
WHERE org_id='local' AND factory_project_id='$project';
SELECT jsonb_agg(jsonb_build_array(action,actor_id,actor_type,targets,metadata,context) ORDER BY targets->0->>'id')
FROM audit_events WHERE org_id='local' AND factory_project_id='$project';

CREATE FUNCTION reject_board_create_phase_fixture() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.board_key = 'rollback-board' AND NEW.phase_key = 'done' THEN
        RAISE EXCEPTION 'Fixture rejects the last phase';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER reject_board_create_phase_fixture BEFORE INSERT ON factory_board_phases
FOR EACH ROW EXECUTE FUNCTION reject_board_create_phase_fixture();
