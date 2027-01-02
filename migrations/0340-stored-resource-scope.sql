DO $$
DECLARE
    target TEXT;
    primary_key TEXT;
    scoped_index RECORD;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtext('scarlett-stored-resource-scope'));

    FOREACH target IN ARRAY ARRAY[
        'scarlett_agents', 'scarlett_agent_versions',
        'scarlett_skills', 'scarlett_skill_versions',
        'scarlett_workspaces', 'scarlett_workspace_versions',
        'scarlett_favorites'
    ] LOOP
        IF to_regclass('public.' || target) IS NULL THEN
            CONTINUE;
        END IF;
        IF NOT EXISTS (
            SELECT 1 FROM pg_catalog.pg_attribute
            WHERE attrelid = to_regclass('public.' || target) AND attname = 'project_id' AND NOT attisdropped
        ) THEN
            EXECUTE format('ALTER TABLE public.%I ADD COLUMN IF NOT EXISTS org_id TEXT, ADD COLUMN IF NOT EXISTS project_id UUID', target);
        END IF;
    END LOOP;

    FOR scoped_index IN
        SELECT * FROM (VALUES
            ('scarlett_agents', 'scarlett_agents_scope_key', 'org_id, project_id, id'),
            ('scarlett_skills', 'scarlett_skills_scope_key', 'org_id, project_id, id'),
            ('scarlett_workspaces', 'scarlett_workspaces_scope_key', 'org_id, project_id, id'),
            ('scarlett_favorites', 'scarlett_favorites_scope_key', 'org_id, project_id, "userId", "entityType", "entityId"')
        ) AS scoped(table_name, index_name, key_columns)
    LOOP
        IF to_regclass('public.' || scoped_index.table_name) IS NULL THEN
            CONTINUE;
        END IF;
        IF to_regclass('public.' || scoped_index.index_name) IS NULL THEN
            EXECUTE format('CREATE UNIQUE INDEX %I ON public.%I (%s) NULLS NOT DISTINCT',
                scoped_index.index_name, scoped_index.table_name, scoped_index.key_columns);
        END IF;
        SELECT conname INTO primary_key FROM pg_catalog.pg_constraint
        WHERE conrelid = to_regclass('public.' || scoped_index.table_name) AND contype = 'p';
        IF primary_key IS NOT NULL THEN
            EXECUTE format('ALTER TABLE public.%I DROP CONSTRAINT %I', scoped_index.table_name, primary_key);
        END IF;
    END LOOP;

    FOR scoped_index IN
        SELECT * FROM (VALUES
            ('scarlett_skill_versions', 'idx_skill_versions_skill_version', 'org_id, project_id, "skillId", "versionNumber"'),
            ('scarlett_workspace_versions', 'idx_workspace_versions_workspace_version', 'org_id, project_id, "workspaceId", "versionNumber"')
        ) AS scoped(table_name, index_name, key_columns)
    LOOP
        IF to_regclass('public.' || scoped_index.index_name) IS NOT NULL
            AND pg_catalog.pg_get_indexdef(to_regclass('public.' || scoped_index.index_name)) NOT LIKE '%project_id%'
        THEN
            EXECUTE format('DROP INDEX public.%I', scoped_index.index_name);
            EXECUTE format('CREATE UNIQUE INDEX %I ON public.%I (%s) NULLS NOT DISTINCT',
                scoped_index.index_name, scoped_index.table_name, scoped_index.key_columns);
        END IF;
    END LOOP;

    IF to_regclass('public.scarlett_agent_versions') IS NOT NULL THEN
        CREATE INDEX IF NOT EXISTS scarlett_agent_versions_scope_idx
            ON public.scarlett_agent_versions (org_id, project_id, "agentId", "versionNumber" DESC);
    END IF;
END $$;
