CREATE FUNCTION scarlett_environment_patch_fail() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN
    IF NEW.id = '$project'::uuid AND NEW.workspace_setup_command = 'must rollback' THEN
        RAISE EXCEPTION 'Scarlett environment replay rejected project update';
    END IF;
    RETURN NEW;
END;
\$\$;
CREATE TRIGGER scarlett_environment_patch_failure BEFORE UPDATE ON factory_projects
    FOR EACH ROW EXECUTE FUNCTION scarlett_environment_patch_fail();

SELECT 'project', (to_jsonb(t) - 'updated_at') FROM factory_projects t WHERE id::text IN ($ids) ORDER BY id;
SELECT 'connection', to_jsonb(t) FROM factory_project_source_control_connections t WHERE factory_project_id::text IN ($ids) ORDER BY id;
SELECT 'repository_link', (to_jsonb(t) - 'updated_at') FROM factory_project_repositories t
  WHERE connection_id IN (SELECT id::text FROM factory_project_source_control_connections WHERE factory_project_id::text IN ($ids)) ORDER BY id;
SELECT 'unrelated_project', (to_jsonb(t) - 'updated_at') FROM factory_projects t WHERE id::text NOT IN ($ids) ORDER BY id;
SELECT 'unrelated_connection', (to_jsonb(t) - 'created_at') FROM factory_project_source_control_connections t
  WHERE factory_project_id::text NOT IN ($ids) ORDER BY id;
SELECT 'unrelated_repository_link', (to_jsonb(t) - 'updated_at') FROM factory_project_repositories t
  WHERE connection_id NOT IN (SELECT id::text FROM factory_project_source_control_connections WHERE factory_project_id::text IN ($ids)) ORDER BY id;

SELECT 'project', id, updated_at FROM factory_projects WHERE id::text IN ($ids) ORDER BY id;
SELECT 'repository_link', pr.id, pr.updated_at FROM factory_project_repositories pr
  WHERE connection_id IN (SELECT id::text FROM factory_project_source_control_connections WHERE factory_project_id::text IN ($ids)) ORDER BY pr.id;
