CREATE OR REPLACE FUNCTION parity_refuse_work_seed() RETURNS trigger LANGUAGE plpgsql AS $fn$
BEGIN
    IF NEW.board_key = 'work' AND NEW.factory_project_id = 'c1000000-0000-4000-8000-000000000001' THEN
        RAISE EXCEPTION 'parity: the Work seed is refused';
    END IF;
    RETURN NEW;
END
$fn$;
DROP TRIGGER IF EXISTS parity_refuse_work_seed ON factory_boards;
CREATE TRIGGER parity_refuse_work_seed BEFORE INSERT ON factory_boards
    FOR EACH ROW EXECUTE FUNCTION parity_refuse_work_seed();

DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='local' AND id='$project';
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','local','local','Unprepared registry fixture',now(),now());

SELECT 'board', to_jsonb(t)-ARRAY['id','created_at','updated_at'] FROM factory_boards t
 WHERE org_id='local' AND factory_project_id='$project' ORDER BY board_key;
SELECT 'phase', to_jsonb(t)-ARRAY['id','created_at','updated_at'] FROM factory_board_phases t
 WHERE org_id='local' AND factory_project_id='$project' ORDER BY board_key,position;
SELECT 'audit', to_jsonb(t)-ARRAY['id','occurred_at','created_at','updated_at'] FROM audit_events t
 WHERE org_id='local' AND factory_project_id='$project' ORDER BY action, targets::text;
