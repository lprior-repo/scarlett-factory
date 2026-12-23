BEGIN;
INSERT INTO source_control_sessions (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,visibility,created_at,updated_at,resources_migrated_at,visibility_checked_at) VALUES
    ('e4100000-0000-4000-8000-000000000007','e4200000-0000-4000-8000-000000000007','e1000000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-start-manual','main','org','2026-01-01','2026-01-01','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000008','e4200000-0000-4000-8000-000000000008','e1000000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-start-unloaded','main','org','2026-01-01','2026-01-01','2026-01-01','2026-01-01');
INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
VALUES ('e4200000-0000-4000-8000-000000000007','a1000000-0000-4000-8000-000000000001','Manual start','{}','2026-01-01','2026-01-01','2026-01-01','2026-01-01'),
    ('e4200000-0000-4000-8000-000000000008','a1000000-0000-4000-8000-000000000001','Unloaded start','{}','2026-01-01','2026-01-01','2026-01-01','2026-01-01');
INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000071','local',NULL,'openai','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,'2026-01-01','2026-01-01');
COMMIT;

SELECT jsonb_build_object(
    'threads', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM scarlett_threads t),
    'sourceSessions', (SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM source_control_sessions s),
    'cards', (SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM factory_board_items c),
    'work', (SELECT jsonb_agg(to_jsonb(w) ORDER BY id) FROM factory_work_items w),
    'pending', (SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM factory_pending_starts p),
    'bindings', (SELECT jsonb_agg(to_jsonb(b) ORDER BY id) FROM factory_run_bindings b)
);
