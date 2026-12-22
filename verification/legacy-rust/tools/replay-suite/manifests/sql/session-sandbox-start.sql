INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, title, visibility, created_at, updated_at)
SELECT '76500000-0000-4000-8000-000000000020', 'parity-title-org-other', project_repository_id, factory_project_id, org_id, user_id, 'fixture/org-other', base_branch, title, 'org', created_at, updated_at
FROM source_control_sessions WHERE session_id = 'parity-title-other-user'
AND NOT EXISTS (SELECT 1 FROM source_control_sessions WHERE session_id = 'parity-title-org-other');
UPDATE source_control_sessions SET visibility = 'private' WHERE session_id = 'parity-title-other-user';

SELECT string_agg(format('SELECT %L AS tbl, t::text AS row FROM %I t WHERE t::text LIKE %L OR t::text LIKE %L', table_name, table_name, '%parity-title-main%', '%parity-title-org-other%'), ' UNION ALL ' ORDER BY table_name)
FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE';
