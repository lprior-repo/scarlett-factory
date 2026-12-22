CREATE FUNCTION parity_project_create_reject() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM factory_projects p WHERE p.id::text=NEW.factory_project_id AND p.org_id=NEW.org_id
        AND p.name=TG_ARGV[0]) THEN
        RAISE EXCEPTION 'synthetic provisioning failure';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER parity_project_create_intake BEFORE INSERT ON factory_intake_route_locks
    FOR EACH ROW EXECUTE FUNCTION parity_project_create_reject('Parity rejected intake');
CREATE TRIGGER parity_project_create_board BEFORE INSERT ON factory_board_phases
    FOR EACH ROW WHEN (NEW.phase_key = 'planning') EXECUTE FUNCTION parity_project_create_reject('Parity rejected Work');

DROP TRIGGER IF EXISTS parity_project_create_intake ON factory_intake_route_locks;
DROP TRIGGER IF EXISTS parity_project_create_board ON factory_board_phases;
DROP FUNCTION IF EXISTS parity_project_create_reject();
