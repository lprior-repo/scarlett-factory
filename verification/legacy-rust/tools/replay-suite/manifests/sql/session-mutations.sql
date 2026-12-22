UPDATE factory_board_items SET sessions = sessions || '{"review":{"sessionId":"parity-title-main","threadId":"parity-title-main"}}'::jsonb WHERE id = '72100000-0000-4000-8000-000000000001';
INSERT INTO source_control_session_repositories (
  id, session_id, project_repository_id, branch, pushed_at, created_at, updated_at
)
SELECT '76600000-0000-4000-8000-000000000005', session_id, project_repository_id, branch,
  '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'
FROM source_control_sessions WHERE session_id = 'parity-title-main'
ON CONFLICT (session_id, project_repository_id) DO NOTHING;

SELECT to_jsonb(s) FROM source_control_sessions s
WHERE s.session_id IN ('parity-title-main','parity-title-other-user','parity-title-other-org') ORDER BY s.session_id;
SELECT to_jsonb(r) FROM factory_run_bindings r
WHERE r.id BETWEEN '76600000-0000-4000-8000-000000000001' AND '76600000-0000-4000-8000-000000000004' ORDER BY r.id;

SELECT 'session', s.session_id, s.user_id, s.visibility FROM source_control_sessions s
WHERE s.session_id LIKE 'parity-title-transfer%' ORDER BY s.session_id;
SELECT 'audit', a.org_id, a.actor_id, a.actor_type, a.action, a.targets, a.metadata,
  a.factory_project_id, a.project_repository_id, a.context
FROM audit_events a WHERE a.action = 'factory.session.owner_transferred' ORDER BY a.targets::text;
SELECT 'message', m.thread_id, m."resourceId", m.role, m.type, m.content FROM scarlett_messages m
WHERE m.thread_id LIKE 'parity-title-transfer%' ORDER BY m.thread_id, m.content;

SELECT string_agg(format('SELECT %L AS tbl, t::text AS row FROM %I t WHERE t::text LIKE %L', table_name, table_name, '%parity-title-main%'), ' UNION ALL ' ORDER BY table_name)
FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE';

UPDATE source_control_sessions SET sandbox_id = 'parity-sandbox-main', sandbox_workdir = '/work' WHERE session_id = 'parity-title-main';

SELECT 'session', s.session_id, s.user_id, s.visibility FROM source_control_sessions s
WHERE s.session_id LIKE 'parity-move-%' ORDER BY s.session_id;
SELECT 'thread', t.id, t."resourceId", t.title, t.metadata::text FROM scarlett_threads t
WHERE t.id LIKE 'parity-move-%' ORDER BY t.id;
SELECT 'message', m.id, m.thread_id, m."resourceId" FROM scarlett_messages m
WHERE m.thread_id LIKE 'parity-move-%' ORDER BY m.id;
